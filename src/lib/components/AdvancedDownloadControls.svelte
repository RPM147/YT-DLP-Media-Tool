<script lang="ts" generics="T extends AdvancedDownloadOptions">
  import {
    DEFAULT_OUTPUT_TEMPLATE,
    OUTPUT_TEMPLATE_PRESETS,
    SPONSORBLOCK_CATEGORIES,
    SPONSORBLOCK_MODES,
    type AdvancedDownloadOptions,
  } from "../api";
  import { t } from "../i18n/index.svelte";

  let { options = $bindable(), disabled = false }: { options: T; disabled?: boolean } = $props();

  function toggleCategory(name: string, checked: boolean) {
    const current = options.sponsorblock_categories;
    options.sponsorblock_categories = checked
      ? [...current, name]
      : current.filter((entry) => entry !== name);
  }
</script>

<div class="space-y-3 text-xs" style="color: var(--text-secondary);">
  <div class="space-y-1.5">
    <label class="flex flex-col gap-1 font-medium">
      {t("options.outputTemplate")}
      <input
        class="input-field px-3 py-2 font-mono text-xs"
        placeholder={DEFAULT_OUTPUT_TEMPLATE}
        spellcheck="false"
        bind:value={options.output_template}
        {disabled}
      />
    </label>
    <div class="flex flex-wrap gap-1.5">
      {#each OUTPUT_TEMPLATE_PRESETS as preset (preset)}
        <button
          type="button"
          class="btn-secondary max-w-full truncate px-2 py-1 font-mono text-[11px]"
          aria-pressed={options.output_template === preset}
          style:color={options.output_template === preset ? "var(--accent)" : undefined}
          onclick={() => (options.output_template = preset)}
          {disabled}
        >{preset}</button>
      {/each}
    </div>
  </div>
  <div class="grid gap-3 sm:grid-cols-3">
    <label class="flex min-w-0 flex-col gap-1 font-medium">
      {t("options.rateLimit")}
      <input
        class="input-field px-3 py-2 text-sm"
        placeholder={t("options.rateExample")}
        bind:value={options.rate_limit}
        {disabled}
      />
    </label>
    <label class="flex min-w-0 flex-col gap-1 font-medium sm:col-span-2">
      {t("options.proxyUrl")}
      <input
        type="password"
        autocomplete="off"
        class="input-field px-3 py-2 text-sm"
        placeholder={t("options.proxyExample")}
        bind:value={options.proxy_url}
        {disabled}
      />
      {#if options.proxy_url?.includes("@")}
        <span class="text-[11px]" style="color: var(--yellow);">{t("options.proxyStorage")}</span>
      {/if}
    </label>
  </div>

  <div class="panel-inset space-y-3 p-3">
    <label class="flex flex-wrap items-center justify-between gap-2 font-semibold">
      {t("options.sponsorblock")}
      <select
        class="input-field px-2.5 py-1.5 font-normal"
        bind:value={options.sponsorblock_mode}
        {disabled}
      >
        {#each SPONSORBLOCK_MODES as mode (mode)}
          <option value={mode}>{t(`options.mode.${mode}`)}</option>
        {/each}
      </select>
    </label>
    <div class="flex flex-wrap gap-x-4 gap-y-2" class:opacity-60={options.sponsorblock_mode === "off"}>
      {#each SPONSORBLOCK_CATEGORIES as category (category)}
        <label class="flex items-center gap-1.5">
          <input
            type="checkbox"
            class="h-4 w-4 accent-[var(--accent)]"
            value={category}
            checked={options.sponsorblock_categories.includes(category)}
            disabled={disabled || options.sponsorblock_mode === "off"}
            onchange={(event) => toggleCategory(category, event.currentTarget.checked)}
          />
          {t(`options.category.${category}`)}
        </label>
      {/each}
    </div>
    {#if options.sponsorblock_mode !== "off" && !options.sponsorblock_categories.length}
      <p role="alert" style="color: var(--red);">{t("options.selectCategory")}</p>
    {/if}
  </div>
</div>
