<script lang="ts">
  import { t } from "../i18n/index.svelte";
  import { builtinPresets, createPresetFromOptions, matchesPreset, MAX_CUSTOM_PRESETS } from "../presets";
  import { downloadsStore, settingsStore } from "../stores";
  import Icon from "./Icon.svelte";

  let custom = $derived(settingsStore.data.download_presets);
  let presets = $derived([...builtinPresets(), ...custom]);
  let full = $derived(custom.length >= MAX_CUSTOM_PRESETS);
  let disabled = $derived(downloadsStore.isActive || settingsStore.saving);
  let editing = $state(false);
  let name = $state("");
  let includeFolder = $state(false);

  function close() {
    editing = false;
    name = "";
    includeFolder = false;
  }

  async function save(event: SubmitEvent) {
    event.preventDefault();
    if (disabled || full || !name.trim()) return;
    const preset = createPresetFromOptions(name, downloadsStore.buildCurrentOptions(), includeFolder);
    if (await settingsStore.updatePartial({ download_presets: [...custom, preset] })) close();
  }
</script>

<section class="panel-card space-y-3 p-3 text-xs" aria-label={t("presets.title")}>
  <div class="flex flex-wrap items-center gap-2">
    <h2 class="px-1 font-semibold">{t("presets.title")}</h2>
    {#each presets as preset (preset.id)}
      {@const active = matchesPreset(downloadsStore.options, preset)}
      <div class="flex max-w-full items-center rounded-full" class:badge-accent={active} class:badge-muted={!active}>
        <button type="button" class="cursor-pointer truncate rounded-full px-3 py-1.5 hover:underline disabled:opacity-50"
          {disabled} aria-pressed={active} onclick={() => downloadsStore.applyPreset(preset)}>
          {preset.name}
        </button>
        {#if !preset.id.startsWith("builtin-")}
          <button type="button" class="mr-1 cursor-pointer rounded-full p-1 hover:text-[var(--red)] disabled:opacity-50"
            {disabled} aria-label={t("presets.delete", { name: preset.name })}
            onclick={() => void settingsStore.updatePartial({ download_presets: custom.filter((p) => p.id !== preset.id) })}>
            <Icon name="x" size={12} />
          </button>
        {/if}
      </div>
    {/each}
    <button type="button" class="btn-secondary ml-auto px-3 py-1.5" aria-expanded={editing}
      disabled={disabled || full} onclick={() => editing ? close() : (editing = true)}>
      {t("presets.add")}
    </button>
    {#if full}
      <span style="color: var(--text-muted)">{t("presets.limit", { count: MAX_CUSTOM_PRESETS })}</span>
    {/if}
  </div>
  {#if editing}
    <form class="panel-inset flex flex-wrap items-center gap-3 p-2" onsubmit={save}>
      <input class="input-field min-w-40 flex-1 px-3 py-2" required maxlength="60" {disabled}
        aria-label={t("presets.name")} placeholder={t("presets.name")} bind:value={name} />
      <label class="flex items-center gap-2">
        <input type="checkbox" class="accent-[var(--accent)]" bind:checked={includeFolder} {disabled} />
        {t("presets.includeFolder")}
      </label>
      <button type="submit" class="btn-primary px-3 py-2" disabled={disabled || full || !name.trim()}>{t("common.save")}</button>
      <button type="button" class="btn-ghost px-3 py-2" onclick={close}>{t("common.cancel")}</button>
    </form>
  {/if}
</section>
