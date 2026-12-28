<script lang="ts">
  import { onMount } from "svelte";
  import SpeechFallback from "./SpeechFallback.svelte";
  import { speechStore } from "../stores/speech.svelte";
  import {
    parseAppError, pickDirectory, type CookieSource, type WatchAction, type WatchTab, type WatchTarget,
  } from "../api";
  import { t } from "../i18n/index.svelte";
  import { applyPresetToOptions, builtinPresets } from "../presets";
  import { downloadsStore, settingsStore, toastStore, transcriptsStore, uiStore, watchesStore } from "../stores";
  import type { WatchEditor } from "../stores/watches.svelte";
  import { cookieKey } from "../utils/cookies";
  import { watchErrorText, youtubeChannelTab } from "../utils/watch";
  import ErrorNotice from "./ErrorNotice.svelte";
  import Icon from "./Icon.svelte";

  let { editor }: { editor: WatchEditor } = $props();

  // The dialog is mounted anew for every edit, so the starting values are read only once.
  // svelte-ignore state_referenced_locally
  const existing = editor.watch;
  const startOptions = existing?.config.options ?? downloadsStore.buildBatchOptions();
  const startTranscript = existing?.config.transcript ?? transcriptsStore.buildRequest();
  const startCookies: CookieSource = existing ? startOptions.cookie_source : { ...uiStore.cookieSource };

  // svelte-ignore state_referenced_locally
  const startUrl = editor.url;

  let url = $state(startUrl);
  let tab = $state<WatchTab>(youtubeChannelTab(startUrl) ?? "videos");
  let target = $state<WatchTarget>(existing?.config.target ?? "video");
  let action = $state<WatchAction>(existing?.config.action ?? "notify");
  let presetId = $state("");
  let folder = $state(startOptions.output_dir);
  onMount(() => { void speechStore.refresh(); });
  let speechFallback = $state(existing?.config.transcript.speech_fallback ?? settingsStore.data.transcript_speech_fallback);
  let transcriptFolder = $state(startTranscript.output_dir);
  let cookies = $state<"start" | "current" | "none">(startCookies.kind === "none" ? "none" : "start");
  const startKey = cookieKey(startCookies);
  let previousKey = cookieKey(uiStore.cookieSource);
  let currentKey = $derived(cookieKey(uiStore.cookieSource));
  let showCurrent = $derived(uiStore.hasActiveCookies && currentKey !== startKey);
  let sameLabel = $derived(showCurrent && uiStore.cookieLabel === cookieLabel(startCookies));

  $effect(() => {
    if (currentKey === previousKey) return;
    previousKey = currentKey;
    if (showCurrent) cookies = "current";
    else if (uiStore.hasActiveCookies) cookies = "start";
    else if (cookies === "current") cookies = "none";
  });

  let saving = $derived(watchesStore.saving);
  let error = $state<string | null>(null);

  const presets = [...builtinPresets(), ...settingsStore.data.download_presets];
  let isChannel = $derived(!existing && youtubeChannelTab(url) !== null);
  let wantsVideo = $derived(target !== "transcript");
  let wantsTranscript = $derived(target !== "video");
  let errorText = $derived(error && watchErrorText(error));

  function cookieLabel(source: CookieSource): string {
    if (source.kind === "browser") return source.profile ? `${source.browser} (${source.profile})` : source.browser;
    return source.kind === "file" ? source.path.split(/[\\/]/).pop() || source.path : "";
  }

  function choosePreset(event: Event & { currentTarget: HTMLSelectElement }) {
    presetId = event.currentTarget.value;
    folder = presets.find((preset) => preset.id === presetId)?.output_dir?.trim() || startOptions.output_dir;
  }

  async function browse(current: string): Promise<string> {
    try {
      return (await pickDirectory(t("watch.folder"), current || undefined)) ?? current;
    } catch (err) {
      toastStore.error(parseAppError(err).message);
      return current;
    }
  }

  async function save(event: SubmitEvent) {
    event.preventDefault();
    if (saving || !url.trim()) return;
    error = null;
    const cookie_source: CookieSource =
      cookies === "none" ? { kind: "none" } : cookies === "current" ? { ...uiStore.cookieSource } : startCookies;
    const preset = presets.find((item) => item.id === presetId);
    const base = preset ? applyPresetToOptions(startOptions, preset) : startOptions;
    const config = {
      target,
      action,
      options: { ...base, output_dir: folder.trim(), cookie_source },
      transcript: {
        ...startTranscript, speech_fallback: speechFallback, output_dir: transcriptFolder.trim(), metadata_only: false, cookie_source,
      },
    };
    try {
      if (existing) await watchesStore.save(existing, config);
      else await watchesStore.add(url.trim(), isChannel ? tab : null, config);
      if (!existing) uiStore.navigate("watch");
    } catch (err) {
      error = parseAppError(err).message;
    }
  }
</script>

<div class="fixed inset-0 z-50 flex items-center justify-center bg-black/60 p-4 backdrop-blur-xs"
  role="dialog" aria-modal="true" aria-labelledby="watch-modal-title">
  <form class="flex max-h-[85vh] w-full max-w-xl flex-col overflow-hidden rounded-2xl border" onsubmit={save}
    style="background-color: var(--bg-mantle); border-color: var(--surface-1); box-shadow: var(--shadow-modal);">
    <div class="flex items-start justify-between gap-4 border-b px-5 py-4" style="border-color: var(--surface-0);">
      <div class="min-w-0">
        <h2 id="watch-modal-title" class="text-base font-bold" style="color: var(--text-primary);">
          {t(existing ? "watch.editTitle" : "watch.addTitle")}
        </h2>
        <p class="mt-0.5 truncate text-xs" style="color: var(--text-muted);">
          {existing ? existing.title : t("watch.addDesc")}
        </p>
      </div>
      <button type="button" class="btn-ghost p-1.5" aria-label={t("common.close")} disabled={saving} onclick={() => watchesStore.closeEditor()}>
        <Icon name="x" size={16} />
      </button>
    </div>

    <div class="flex-1 space-y-4 overflow-y-auto px-5 py-4 text-xs" style="color: var(--text-secondary);">
      {#if !existing}
        <label class="block space-y-1">
          <span class="font-semibold">{t("watch.url")}</span>
          <input type="url" required class="input-field w-full px-3 py-2 text-sm" bind:value={url} disabled={saving}
            oninput={() => { tab = youtubeChannelTab(url) ?? tab; error = null; }} />
        </label>
      {/if}
      <div class="grid grid-cols-1 gap-3 sm:grid-cols-2">
        {#if isChannel}
          <label class="space-y-1">
            <span class="font-semibold">{t("watch.tab")}</span>
            <select class="input-field w-full px-3 py-2" bind:value={tab} disabled={saving}>
              {#each ["videos", "shorts", "streams"] as const as value (value)}
                <option {value}>{t(`watch.tab.${value}`)}</option>
              {/each}
            </select>
          </label>
        {/if}
        <label class="space-y-1">
          <span class="font-semibold">{t("watch.target")}</span>
          <select class="input-field w-full px-3 py-2" bind:value={target} disabled={saving}>
            {#each ["video", "transcript", "both"] as const as value (value)}
              <option {value}>{t(`watch.target.${value}`)}</option>
            {/each}
          </select>
        </label>
        <label class="space-y-1">
          <span class="font-semibold">{t("watch.action")}</span>
          <select class="input-field w-full px-3 py-2" bind:value={action} disabled={saving}>
            {#each ["notify", "queue", "download"] as const as value (value)}
              <option {value}>{t(`watch.action.${value}`)}</option>
            {/each}
          </select>
        </label>
      </div>
      <p style="color: var(--text-muted);">{t(`watch.actionDesc.${action}`)}</p>

      {#if wantsVideo}
        <label class="block space-y-1">
          <span class="font-semibold">{t("watch.preset")}</span>
          <select class="input-field w-full px-3 py-2" value={presetId} onchange={choosePreset} disabled={saving}>
            <option value="">{t(existing ? "watch.presetKeep" : "watch.presetCurrent")}</option>
            {#each presets as preset (preset.id)}
              <option value={preset.id}>{preset.name}</option>
            {/each}
          </select>
          <span class="block" style="color: var(--text-muted);">{t("watch.presetDesc")}</span>
        </label>
        <div class="space-y-1">
          <label class="font-semibold" for="watch-folder">{t("watch.folder")}</label>
          <div class="flex gap-2">
            <input id="watch-folder" class="input-field min-w-0 flex-1 px-3 py-2" bind:value={folder} disabled={saving} />
            <button type="button" class="btn-secondary px-3 py-2" disabled={saving}
              onclick={async () => { folder = await browse(folder); }}>{t("common.browse")}</button>
          </div>
        </div>
      {/if}
      {#if wantsTranscript}
        <div class="space-y-1">
          <label class="font-semibold" for="watch-transcript-folder">{t("watch.transcriptFolder")}</label>
          <div class="flex gap-2">
            <input id="watch-transcript-folder" class="input-field min-w-0 flex-1 px-3 py-2"
              bind:value={transcriptFolder} disabled={saving} />
            <button type="button" class="btn-secondary px-3 py-2" disabled={saving}
              onclick={async () => { transcriptFolder = await browse(transcriptFolder); }}>{t("common.browse")}</button>
          </div>
          <p style="color: var(--text-muted);">
            {t(existing ? "watch.transcriptKeepDesc" : "watch.transcriptDesc", {
              languages: startTranscript.languages.join(", "), days: speechFallback ? 7 : 3,
            })}
          </p>
          <SpeechFallback bind:checked={speechFallback} watch disabled={saving} />
        </div>
      {/if}
      <label class="block space-y-1">
        <span class="font-semibold">{t("nav.cookies")}</span>
        <select class="input-field w-full px-3 py-2" bind:value={cookies} disabled={saving}>
          <option value="none">{t("nav.cookiesNone")}</option>
          {#if startCookies.kind !== "none"}
            <option value="start">{sameLabel && startCookies.kind === "file" ? startCookies.path : cookieLabel(startCookies)}</option>
          {/if}
          {#if showCurrent}
            <option value="current">{sameLabel && uiStore.cookieSource.kind === "file" ? uiStore.cookieSource.path : uiStore.cookieLabel}</option>
          {/if}
        </select>
        <span class="block" style="color: var(--text-muted);">{t("watch.cookiesDesc")}</span>
      </label>
    </div>

    {#if errorText}
      <p role="alert" class="badge-red mx-5 my-3 rounded-xl px-3.5 py-2.5 text-xs">{errorText}</p>
    {:else if error}
      <ErrorNotice class="mx-5 my-3" message={error} />
    {/if}

    <div class="flex flex-wrap items-center justify-end gap-2 border-t px-5 py-3.5" style="border-color: var(--surface-0);">
      {#if saving && !existing}
        <span role="status" class="mr-auto text-xs" style="color: var(--text-muted);">{t("watch.reading")}</span>
      {/if}
      <button type="button" class="btn-secondary px-4 py-2 text-xs" disabled={saving} onclick={() => watchesStore.closeEditor()}>{t("common.cancel")}</button>
      <button type="submit" class="btn-primary flex items-center gap-1.5 px-4 py-2 text-xs" disabled={saving || !url.trim()}>
        {#if saving}<Icon name="refresh" size={13} class="animate-spin-smooth" />{/if}
        {t(existing ? "common.save" : "watch.follow")}
      </button>
    </div>
  </form>
</div>
