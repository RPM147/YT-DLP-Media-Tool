<script lang="ts">
  import { untrack } from "svelte";
  import {
    ALL_TOOLS,
    MAX_ROUTING_RULES,
    exportSettingsBundle,
    importSettingsBundle,
    saveFile,
    type SettingsImportMode,
    type AutoRoutingRule,
    AUDIO_FORMATS,
    AUDIO_QUALITIES,
    CATPPUCCIN_ACCENT_PRESETS,
    SUBTITLE_FORMATS,
    TRANSCRIPT_OUTPUT_FORMATS,
    VIDEO_FORMATS,
    VIDEO_QUALITIES,
    copyToClipboard,
    clearDownloadArchive,
    getAutostart,
    getDownloadArchiveStatus,
    setAutostart,
    isTauriRuntime,
    parseAppError,
    createDefaultSettings,
    pickDirectory,
    pickFile,
    type AppSettings,
    type DownloadArchiveStatus,
    type ToolKind,
    type ToolSource,
  } from "../api";
  import { t, type TranslationKey } from "../i18n/index.svelte";
  import {
    applyThemeToDocument,
    clipboardStore,
    downloadsStore,
    logsStore,
    queueStore,
    studioStore,
    settingsStore,
    toastStore,
    toolsStore,
    transcriptsStore,
    uiStore,
    type SettingsTabId,
  } from "../stores";
  import SpeechFallback from "./SpeechFallback.svelte";
  import { speechStore } from "../stores/speech.svelte";
  import { builtinPresets } from "../presets";
  import { formatBytes, isAudioFormat } from "../utils/format";
  import AdvancedDownloadControls from "./AdvancedDownloadControls.svelte";
  import Icon, { type IconName } from "./Icon.svelte";

  let open = $derived(uiStore.settingsOpen);
  let activeTab = $derived(uiStore.settingsTab);
  let draft = $state<AppSettings>(createDefaultSettings());
  let initializedForOpen = false;
  let archive = $state<DownloadArchiveStatus | null>(null);
  let archiveError = $state("");
  let confirmingClear = $state(false);
  let clearing = $state(false);
  let refreshArchive = $state(0);
  let pathChanged = $derived((draft.download_archive_path?.trim() || null)
    !== (settingsStore.data.download_archive_path ?? null));
  let clearDisabled = $derived(pathChanged || !archive?.exists || clearing || settingsStore.saving
    || downloadsStore.isActive || queueStore.summary.downloading > 0);

  /** Kept by Windows, not in the settings file. Null until it has been read. */
  let savedAutostart = $state<boolean | null>(null);
  let autostart = $state(false);

  let autostartRead: symbol | null = null;
  let autostartReset = false;

  // Read once each time the window opens, so that switching tabs keeps an unsaved change.
  $effect(() => {
    if (!open) {
      autostartRead = null;
      savedAutostart = null;
      autostartReset = false;
    } else if (!autostartRead && isTauriRuntime()) {
      const read = (autostartRead = Symbol());
      void getAutostart().then((enabled) => {
        if (read !== autostartRead || savedAutostart !== null) return;
        savedAutostart = enabled;
        if (!autostartReset) autostart = enabled;
      }).catch((err) => {
        logsStore.append("app", "warn", `Startup entry could not be read: ${parseAppError(err).message}`);
      });
    }
  });

  let confirmingInstall = $state(false);
  let activeWork = $derived(studioStore.isActive || downloadsStore.isActive || queueStore.summary.downloading > 0 ||
    transcriptsStore.runningSingle || transcriptsStore.summary.running);
  let verified = $derived(toolsStore.verifiedAppUpdate?.version === toolsStore.appUpdate?.latest_version
    ? toolsStore.verifiedAppUpdate : null);

  $effect(() => {
    if (!open || activeTab !== "tools" || !verified || !activeWork) confirmingInstall = false;
  });

  function launchInstaller() {
    if (activeWork && !confirmingInstall) {
      confirmingInstall = true;
      return;
    }
    confirmingInstall = false;
    void toolsStore.launchVerifiedAppUpdate();
  }

  function installerFolder(path: string) {
    const separator = Math.max(path.lastIndexOf("\\"), path.lastIndexOf("/"));
    if (separator < 0 || separator === path.length - 1) return "";
    return path.slice(0, separator === 0 || path[separator - 1] === ":" ? separator + 1 : separator);
  }

  $effect(() => {
    if (!open || activeTab !== "advanced") return;
    refreshArchive;
    let cancelled = false;
    archive = null;
    archiveError = "";
    confirmingClear = false;
    if (!isTauriRuntime()) return;
    void getDownloadArchiveStatus().then((status) => {
      if (!cancelled) archive = status;
    }).catch((err) => {
      if (!cancelled) archiveError = parseAppError(err).message;
    });
    return () => { cancelled = true; };
  });

  async function browseArchive() {
    try {
      const path = await pickFile(t("settings.archivePath"), [
        { name: t("settings.archiveFile"), extensions: ["txt"] },
      ], draft.download_archive_path ?? archive?.path);
      if (path) draft.download_archive_path = path;
    } catch (err) {
      toastStore.error(parseAppError(err).message);
    }
  }

  async function clearArchive() {
    if (clearDisabled) return;
    if (!confirmingClear) {
      confirmingClear = true;
      return;
    }
    confirmingClear = false;
    clearing = true;
    try {
      const count = await clearDownloadArchive();
      toastStore.success(t("settings.archiveCleared", { count }));
    } catch (err) {
      toastStore.error(parseAppError(err).message);
    } finally {
      clearing = false;
      refreshArchive++;
    }
  }

  const tabs: { id: SettingsTabId; labelKey: TranslationKey; icon: IconName }[] = [
    { id: "general", labelKey: "settings.tabGeneral", icon: "settings" },
    { id: "advanced", labelKey: "settings.tabAdvanced", icon: "sliders" },
    { id: "transcripts", labelKey: "settings.tabTranscripts", icon: "transcripts" },
    { id: "tools", labelKey: "settings.tabTools", icon: "wrench" },
  ];

  $effect(() => {
    if (uiStore.settingsOpen) {
      if (!initializedForOpen) {
        untrack(() => syncDraft(settingsStore.data));
        initializedForOpen = true;
        if (!untrack(() => toolsStore.report)) {
          void toolsStore.refresh();
        }
      }
    } else if (initializedForOpen) {
      initializedForOpen = false;
      // Always sync document theme back to persisted settings on close (including Escape key).
      const saved = untrack(() => settingsStore.data);
      applyThemeToDocument(saved.theme_mode, saved.theme_accent);
    }
  });

  $effect(() => {
    if (open && activeTab === "transcripts" && isTauriRuntime()) {
      void speechStore.refresh();
    }
  });

  function qualityLabel(q: string): string {
    if (q === "Best Quality") return t("options.qualityBest");
    if (q === "Audio Only") return t("options.qualityAudioOnly");
    return q;
  }

  function handleDefaultQualityChange(nextQuality: string) {
    let nextFormat = draft.default_format;
    if (nextQuality === "Audio Only" && !isAudioFormat(nextFormat)) {
      nextFormat = "mp3";
    } else if (nextQuality !== "Audio Only" && isAudioFormat(nextFormat)) {
      nextFormat = "mp4";
    }
    draft.default_quality = nextQuality;
    draft.default_format = nextFormat;
  }

  function handleDefaultFormatChange(nextFormat: string) {
    let nextQuality = draft.default_quality;
    if (isAudioFormat(nextFormat)) {
      nextQuality = "Audio Only";
    } else if (nextQuality === "Audio Only") {
      nextQuality = "Best Quality";
    }
    draft.default_format = nextFormat;
    draft.default_quality = nextQuality;
  }

  function previewVisuals() {
    applyThemeToDocument(draft.theme_mode, draft.theme_accent);
  }

  let bundleBusy = $state(false);
  let editorOpen = $state(false);
  let editor = $state<AutoRoutingRule>({ id: "", name: "", enabled: true, preset_id: null });
  let editing = $derived(editorOpen && draft.routing_rules.some(rule => rule.id === editor.id));
  let targetPresets = $derived([...builtinPresets(), ...draft.download_presets]);

  $effect(() => {
    const section = uiStore.settingsSection;
    if (!open || !section) return;
    document.getElementById(section)?.scrollIntoView?.({ block: "start" });
  });

  function syncDraft(current: AppSettings) {
    editorOpen = false;
    draft = {
      ...current,
      routing_rules: current.routing_rules.map(r => ({ ...r })),
      llm_prompt_recipes: current.llm_prompt_recipes.map((recipe) => ({ ...recipe })),
      download_presets: current.download_presets.map((preset) => ({
        ...preset,
        subtitle_langs: [...preset.subtitle_langs],
        sponsorblock_categories: [...preset.sponsorblock_categories],
      })),
      sponsorblock_categories: [...current.sponsorblock_categories],
      cookie_source: { ...current.cookie_source },
      custom_tool_paths: { ...current.custom_tool_paths },
    };
  }

  function applyDefaults(saved: AppSettings) {
    clipboardStore.handleEvent({ event: "status_changed", enabled: saved.clipboard_watcher_enabled });
    uiStore.applySettingsDefaults(saved);
    downloadsStore.applySettingsDefaults(saved);
    transcriptsStore.applySettingsDefaults(saved);
    void toolsStore.refresh();
  }

  async function backup(mode: "export" | SettingsImportMode) {
    if (bundleBusy || settingsStore.saving) return;
    bundleBusy = true;
    const filters = [{ name: t("backup.title"), extensions: ["json"] }];
    try {
      if (mode === "export") {
        const path = await saveFile(t("backup.export"), filters, "rpms-media-tool-backup.json");
        if (!path) return;
        const result = await exportSettingsBundle(path);
        toastStore.success(t("backup.exported", {
          presets: result.preset_count, recipes: result.recipe_count, rules: result.routing_rule_count,
          watches: result.watch_count,
        }));
      } else {
        const path = await pickFile(t(mode === "merge" ? "backup.merge" : "backup.replace"), filters);
        if (!path) return;
        const result = await importSettingsBundle(path, mode);
        settingsStore.data = result.settings;
        settingsStore.applyVisuals(result.settings);
        syncDraft(result.settings);
        applyDefaults(result.settings);
        const message = t("backup.imported", {
          presets: result.presets_imported, recipes: result.recipes_imported, rules: result.routing_rules_imported,
          watches: result.watches_imported,
        });
        toastStore.success(result.watches_skipped > 0
          ? message + " " + t("backup.skipped", { count: result.watches_skipped })
          : message);
      }
    } catch (err) {
      toastStore.error(parseAppError(err).message);
    } finally {
      bundleBusy = false;
    }
  }

  let validation = $derived.by(() => {
    if (!editorOpen) return "";
    const { min_duration_secs: min, max_duration_secs: max } = editor;
    if (!editor.name.trim()) return t("routing.needName");
    if (!editor.host_pattern?.trim() && !editor.channel_contains?.trim() && min == null && max == null)
      return t("routing.needMatcher");
    if ([min, max].some(v => v != null && (!Number.isInteger(v) || v < 0 || v > 604800)))
      return t("routing.invalidTime");
    if (min != null && max != null && min > max) return t("routing.order");
    const folder = editor.output_dir?.trim();
    if (!folder && !editor.preset_id) return t("routing.needAction");
    if (folder && (!/^(?:[a-z]:[\\/]|[\\/]{2}[^.?\\/])[^:]*$/i.test(folder)
      || folder.split(/[\\/]/).some(part => part.trimEnd() === ".."))) return t("routing.invalidFolder");
    return "";
  });

  async function browseTarget(rule: AutoRoutingRule) {
    try {
      const path = await pickDirectory(t("routing.folder"), rule.output_dir ?? undefined);
      if (path) rule.output_dir = path;
    } catch (err) {
      toastStore.error(parseAppError(err).message);
    }
  }

  function saveRule() {
    if (!editorOpen || validation) return;
    const rule = { ...editor, name: editor.name.trim(), host_pattern: editor.host_pattern?.trim() || null,
      channel_contains: editor.channel_contains?.trim() || null, output_dir: editor.output_dir?.trim() || null,
      preset_id: editor.preset_id || null };
    const index = draft.routing_rules.findIndex(r => r.id === rule.id);
    if (index >= 0) draft.routing_rules[index] = rule;
    else if (draft.routing_rules.length < MAX_ROUTING_RULES) draft.routing_rules.push(rule);
    editorOpen = false;
  }

  function moveRule(index: number, delta: number) {
    const rules = draft.routing_rules;
    const next = index + delta;
    [rules[index], rules[next]] = [rules[next], rules[index]];
  }

  function closeAndRevert() {
    applyThemeToDocument(settingsStore.data.theme_mode, settingsStore.data.theme_accent);
    uiStore.closeSettings();
  }

  async function saveAll() {
    if (draft.sponsorblock_mode !== "off" && !draft.sponsorblock_categories.length) {
      uiStore.openSettings("advanced");
      toastStore.warning(t("options.selectCategory"));
      return;
    }
    if (savedAutostart === null ? autostartReset : autostart !== savedAutostart) {
      try {
        await setAutostart(autostart);
        savedAutostart = autostart;
      } catch (err) {
        toastStore.error(t("settings.autostartFailed", { error: parseAppError(err).message }));
        return;
      }
    }
    draft.min_free_space_gb = Math.min(10000, Math.max(0, Math.trunc(draft.min_free_space_gb ?? settingsStore.data.min_free_space_gb)));
    const saved = await settingsStore.save(draft);
    if (saved) {
      applyDefaults(saved);
      uiStore.closeSettings();
    }
  }

  function resetToDefaults() {
    confirmingClear = false;
    editorOpen = false;
    const defaults = createDefaultSettings();
    draft = {
      ...defaults,
      routing_rules: draft.routing_rules,
      llm_prompt_recipes: draft.llm_prompt_recipes.map((recipe) => ({ ...recipe })),
      download_presets: draft.download_presets,
      download_path: draft.download_path || defaults.download_path,
      transcript_output_path: draft.transcript_output_path || defaults.transcript_output_path,
    };
    autostartReset = autostartRead !== null;
    autostart = false;
    previewVisuals();
  }

  async function browseDownloadPath() {
    const picked = await pickDirectory(t("settings.downloadPath"), draft.download_path);
    if (picked) draft.download_path = picked;
  }

  async function browseTranscriptPath() {
    const picked = await pickDirectory(
      t("transcripts.outputDir"),
      draft.transcript_output_path
    );
    if (picked) draft.transcript_output_path = picked;
  }

  async function browseCustomTool(tool: ToolKind) {
    const picked = await pickFile(tool, undefined, draft.custom_tool_paths[tool]);
    if (picked) {
      draft.custom_tool_paths = { ...draft.custom_tool_paths, [tool]: picked };
    }
  }

  function updateCustomToolPath(tool: ToolKind, value: string) {
    const next = { ...draft.custom_tool_paths };
    if (value.trim()) {
      next[tool] = value;
    } else {
      delete next[tool];
    }
    draft.custom_tool_paths = next;
  }

  async function copyDigest(digest: string) {
    if (await copyToClipboard(digest)) toastStore.info(t("common.copied"));
    else toastStore.warning(t("tools.copyFailed"));
  }

  function sourceLabel(source: ToolSource | null): string {
    if (!source) return "-";
    const key = `tools.source.${source}` as TranslationKey;
    return t(key);
  }
</script>

{#if open}
  <div
    class="fixed inset-0 z-50 flex items-center justify-center bg-black/60 p-4 backdrop-blur-xs"
    role="dialog"
    aria-modal="true"
    aria-labelledby="settings-modal-title"
  >
    <div
      class="flex max-h-[88vh] w-full max-w-4xl flex-col overflow-hidden rounded-2xl border"
      style="background-color: var(--bg-mantle); border-color: var(--surface-1); box-shadow: var(--shadow-modal);"
    >
      <!-- Header -->
      <div class="flex items-center justify-between border-b px-5 py-4" style="border-color: var(--surface-0);">
        <div class="flex items-center gap-2.5">
          <span style="color: var(--accent);">
            <Icon name="settings" size={18} />
          </span>
          <h2 id="settings-modal-title" class="text-base font-bold" style="color: var(--text-primary);">
            {t("settings.title")}
          </h2>
        </div>
        <button
          type="button"
          onclick={closeAndRevert}
          aria-label={t("common.close")}
          class="btn-ghost p-1.5"
        >
          <Icon name="x" size={16} />
        </button>
      </div>

      <!-- Tabs Bar -->
      <div class="flex flex-wrap gap-1 border-b px-5 py-2.5" style="border-color: var(--surface-0); background-color: var(--bg-crust);" role="tablist">
        {#each tabs as tab (tab.id)}
          {@const selected = activeTab === tab.id}
          <button
            type="button"
            role="tab"
            aria-selected={selected}
            onclick={() => uiStore.openSettings(tab.id)}
            class="flex cursor-pointer items-center gap-1.5 rounded-lg px-3 py-1.5 text-xs font-semibold transition-colors"
            style={selected
              ? "background-color: rgba(var(--accent-rgb), 0.18); color: var(--accent);"
              : "background-color: transparent; color: var(--text-secondary);"}
          >
            <Icon name={tab.icon} size={14} />
            <span>{t(tab.labelKey)}</span>
          </button>
        {/each}
      </div>

      <!-- Tab Content -->
      <div class="flex-1 overflow-y-auto p-5">
        {#if activeTab === "general"}
          <div class="space-y-5">
            <!-- Download Directory -->
            <div class="space-y-1.5">
              <span class="text-xs font-semibold" style="color: var(--text-secondary);">
                {t("settings.downloadPath")}
              </span>
              <div class="flex gap-2">
                <input
                  type="text"
                  class="input-field min-w-0 flex-1 px-3 py-2 text-sm"
                  bind:value={draft.download_path}
                />
                <button
                  type="button"
                  onclick={() => void browseDownloadPath()}
                  class="btn-secondary flex items-center gap-1.5 px-3 py-2 text-xs"
                >
                  <Icon name="folder" size={14} />
                  <span>{t("common.browse")}</span>
                </button>
              </div>
            </div>

            <div class="space-y-1.5">
              <label for="min-free-space" class="block text-xs font-semibold" style="color: var(--text-secondary);">
                {t("settings.minFreeSpace")}
              </label>
              <input id="min-free-space" type="number" min="0" max="10000" step="1"
                aria-describedby="min-free-space-desc" class="input-field w-28 px-3 py-2 text-sm"
                bind:value={draft.min_free_space_gb} />
              <p id="min-free-space-desc" class="text-xs" style="color: var(--text-muted);">
                {t("settings.minFreeSpaceDesc")}
              </p>
            </div>

            <!-- Theme & Language -->
            <div class="grid grid-cols-1 gap-4 sm:grid-cols-2">
              <div class="space-y-1.5">
                <span class="text-xs font-semibold" style="color: var(--text-secondary);">
                  {t("settings.themeMode")}
                </span>
                <div class="grid grid-cols-2 gap-2">
                  <button
                    type="button"
                    onclick={() => {
                      draft.theme_mode = "dark";
                      previewVisuals();
                    }}
                    class="flex cursor-pointer items-center justify-center gap-2 rounded-xl border px-3 py-2.5 text-xs font-semibold"
                    style={draft.theme_mode === "dark"
                      ? "background-color: rgba(var(--accent-rgb), 0.16); border-color: var(--accent); color: var(--accent);"
                      : "background-color: var(--bg-crust); border-color: var(--surface-0); color: var(--text-secondary);"}
                  >
                    <Icon name="moon" size={14} />
                    <span>{t("nav.themeDark")}</span>
                  </button>
                  <button
                    type="button"
                    onclick={() => {
                      draft.theme_mode = "light";
                      previewVisuals();
                    }}
                    class="flex cursor-pointer items-center justify-center gap-2 rounded-xl border px-3 py-2.5 text-xs font-semibold"
                    style={draft.theme_mode === "light"
                      ? "background-color: rgba(var(--accent-rgb), 0.16); border-color: var(--accent); color: var(--accent);"
                      : "background-color: var(--bg-crust); border-color: var(--surface-0); color: var(--text-secondary);"}
                  >
                    <Icon name="sun" size={14} />
                    <span>{t("nav.themeLight")}</span>
                  </button>
                </div>
              </div>

              <label class="flex flex-col gap-1.5 text-xs">
                <span class="font-semibold" style="color: var(--text-secondary);">
                  {t("settings.language")}
                </span>
                <select class="input-field px-3 py-2.5 text-sm" bind:value={draft.language}>
                  <option value="en">{t("settings.languageEn")}</option>
                  <option value="tr">{t("settings.languageTr")}</option>
                </select>
              </label>
            </div>

            <!-- Accent Color Picker -->
            <div class="space-y-2">
              <span class="text-xs font-semibold" style="color: var(--text-secondary);">
                {t("settings.accentColor")}
              </span>
              <div class="flex flex-wrap items-center gap-2">
                {#each CATPPUCCIN_ACCENT_PRESETS as swatch (swatch.hex)}
                  {@const selected = draft.theme_accent.toLowerCase() === swatch.hex.toLowerCase()}
                  <button
                    type="button"
                    title={swatch.name}
                    aria-label={swatch.name}
                    onclick={() => {
                      draft.theme_accent = swatch.hex;
                      previewVisuals();
                    }}
                    class="h-7 w-7 cursor-pointer rounded-full transition-transform hover:scale-110"
                    style={`background-color: ${swatch.hex}; box-shadow: ${selected ? "0 0 0 2px var(--bg-mantle), 0 0 0 4px var(--text-primary)" : "none"};`}
                  ></button>
                {/each}

                <div class="ml-2 flex items-center gap-2">
                  <input
                    type="color"
                    bind:value={draft.theme_accent}
                    oninput={previewVisuals}
                    class="h-7 w-9 cursor-pointer rounded border bg-transparent"
                    style="border-color: var(--surface-1);"
                  />
                  <input
                    type="text"
                    class="input-field w-24 px-2 py-1 font-mono text-xs"
                    bind:value={draft.theme_accent}
                    oninput={previewVisuals}
                  />
                </div>
              </div>
            </div>

            <!-- Default Media Choices -->
            <div class="grid grid-cols-1 gap-3 sm:grid-cols-3">
              <label class="flex flex-col gap-1 text-xs">
                <span class="font-medium" style="color: var(--text-secondary);">
                  {t("settings.defaultQuality")}
                </span>
                <select
                  class="input-field px-3 py-2 text-sm"
                  value={draft.default_quality}
                  onchange={(e) =>
                    handleDefaultQualityChange((e.currentTarget as HTMLSelectElement).value)}
                >
                  {#each VIDEO_QUALITIES as q (q)}
                    <option value={q}>{qualityLabel(q)}</option>
                  {/each}
                </select>
              </label>

              <label class="flex flex-col gap-1 text-xs">
                <span class="font-medium" style="color: var(--text-secondary);">
                  {t("settings.defaultFormat")}
                </span>
                <select
                  class="input-field px-3 py-2 text-sm"
                  value={draft.default_format}
                  onchange={(e) =>
                    handleDefaultFormatChange((e.currentTarget as HTMLSelectElement).value)}
                >
                  <optgroup label={t("options.videoFormats")}>
                    {#each VIDEO_FORMATS as f (f)}
                      <option value={f}>{f.toUpperCase()}</option>
                    {/each}
                  </optgroup>
                  <optgroup label={t("options.audioFormats")}>
                    {#each AUDIO_FORMATS as f (f)}
                      <option value={f}>{f.toUpperCase()}</option>
                    {/each}
                  </optgroup>
                </select>
              </label>

              <label class="flex flex-col gap-1 text-xs">
                <span class="font-medium" style="color: var(--text-secondary);">
                  {t("settings.defaultAudioQuality")}
                </span>
                <select class="input-field px-3 py-2 text-sm" bind:value={draft.default_audio_quality}>
                  {#each AUDIO_QUALITIES as aq (aq)}
                    <option value={aq}>
                      {aq === "best" ? t("options.audioBest") : `${aq} kbps`}
                    </option>
                  {/each}
                </select>
              </label>
            </div>

            <!-- Desktop Integration -->
            <div class="panel-inset space-y-3 p-4">
              <label class="flex cursor-pointer items-start gap-3">
                <input type="checkbox" bind:checked={draft.clipboard_watcher_enabled}
                  class="mt-0.5 h-4 w-4 shrink-0 accent-[var(--accent)]" />
                <span>
                  <span class="block text-xs font-semibold">{t("clipboard.title")}</span>
                  <span class="block text-[11px]" style="color: var(--text-muted);">{t("clipboard.privacy")}</span>
                </span>
              </label>
              <label class="flex cursor-pointer items-start gap-3">
                <input
                  type="checkbox"
                  bind:checked={draft.minimize_to_tray}
                  class="mt-0.5 h-4 w-4 accent-[var(--accent)]"
                />
                <div>
                  <div class="text-xs font-semibold" style="color: var(--text-primary);">
                    {t("settings.minimizeToTray")}
                  </div>
                  <div class="text-[11px]" style="color: var(--text-muted);">
                    {t("settings.minimizeToTrayDesc")}
                  </div>
                </div>
              </label>

              <label class="flex cursor-pointer items-start gap-3">
                <input type="checkbox" bind:checked={autostart} disabled={savedAutostart === null}
                  class="mt-0.5 h-4 w-4 shrink-0 accent-[var(--accent)]" />
                <span>
                  <span class="block text-xs font-semibold">{t("settings.autostart")}</span>
                  <span class="block text-[11px]" style="color: var(--text-muted)">{t("settings.autostartDesc")}</span>
                </span>
              </label>

              <label class="flex cursor-pointer items-start gap-3">
                <input
                  type="checkbox"
                  bind:checked={draft.notify_on_complete}
                  class="mt-0.5 h-4 w-4 accent-[var(--accent)]"
                />
                <div>
                  <div class="text-xs font-semibold" style="color: var(--text-primary);">
                    {t("settings.notifyOnComplete")}
                  </div>
                  <div class="text-[11px]" style="color: var(--text-muted);">
                    {t("settings.notifyOnCompleteDesc")}
                  </div>
                </div>
              </label>

              <label class="flex cursor-pointer items-start gap-3">
                <input type="checkbox" bind:checked={draft.prevent_sleep_while_active}
                  class="mt-0.5 h-4 w-4 shrink-0 accent-[var(--accent)]" />
                <span>
                  <span class="block text-xs font-semibold">{t("settings.preventSleep")}</span>
                  <span class="text-[11px]" style="color: var(--text-muted)">{t("settings.preventSleepDesc")}</span>
                </span>
              </label>

              <label class="flex cursor-pointer items-start gap-3">
                <input type="checkbox" bind:checked={draft.auto_retry_downloads}
                  class="mt-0.5 h-4 w-4 shrink-0 accent-[var(--accent)]" />
                <span>
                  <span class="block text-xs font-semibold">{t("settings.autoRetry")}</span>
                  <span class="block text-[11px]" style="color: var(--text-muted)">{t("settings.autoRetryDesc")}</span>
                </span>
              </label>
            </div>
            <section id="backup" class="panel-inset space-y-2 p-4 text-xs">
              <h3 class="font-semibold">{t("backup.title")}</h3>
              <p class="text-(--text-secondary)">{t("backup.privacy")}</p>
              <p class="text-(--text-muted)">{t("backup.note")}</p>
              <div class="flex flex-wrap gap-2">
                {#each (["export", "merge", "replace"] as const) as mode}
                  <button class="btn-secondary px-3 py-2" disabled={bundleBusy || settingsStore.saving}
                    onclick={() => void backup(mode)}>{t(`backup.${mode}`)}</button>
                {/each}
              </div>
            </section>
          </div>
        {:else if activeTab === "advanced"}
          <div class="space-y-5">
            <section id="routing" class="panel-inset space-y-3 p-4 text-xs">
              <div class="flex items-center gap-3">
                <h3 class="font-semibold">{t("routing.title")}</h3>
                <span class="mr-auto tabular-nums">{draft.routing_rules.length} / {MAX_ROUTING_RULES}</span>
                <button class="btn-secondary px-3 py-1.5" disabled={editorOpen || draft.routing_rules.length >= MAX_ROUTING_RULES}
                  onclick={() => { editor = { id: crypto.randomUUID(), name: "", enabled: true, preset_id: null }; editorOpen = true; }}>{t("routing.add")}</button>
              </div>
              <p class="text-(--text-secondary)">{t("routing.hint")}</p>
              {#if editorOpen}
                <div class="grid grid-cols-2 gap-2">
                  <label class="flex flex-col gap-1">{t("routing.name")}
                    <input class="input-field px-2 py-1.5" maxlength="60" bind:value={editor.name} />
                  </label>
                  <label class="flex flex-col gap-1">{t("routing.host")}
                    <input class="input-field px-2 py-1.5" maxlength="240" placeholder={t("routing.example")} bind:value={editor.host_pattern} />
                  </label>
                  <label class="flex flex-col gap-1">{t("routing.channel")}
                    <input class="input-field px-2 py-1.5" maxlength="120" bind:value={editor.channel_contains} />
                  </label>
                  <label class="flex flex-col gap-1">{t("routing.preset")}
                    <select class="input-field px-2 py-1.5" bind:value={editor.preset_id}>
                      <option value={null}>{t("common.none")}</option>
                      {#each targetPresets as preset}
                        <option value={preset.id}>{preset.name}</option>
                      {/each}
                    </select>
                  </label>
                  <label class="flex flex-col gap-1">{t("routing.min")}
                    <input class="input-field px-2 py-1.5" type="number" min="0" max="604800" bind:value={editor.min_duration_secs} />
                  </label>
                  <label class="flex flex-col gap-1">{t("routing.max")}
                    <input class="input-field px-2 py-1.5" type="number" min="0" max="604800" bind:value={editor.max_duration_secs} />
                  </label>
                  <div class="col-span-2 flex items-end gap-2">
                    <label class="flex flex-1 flex-col gap-1">{t("routing.folder")}
                      <input class="input-field px-2 py-1.5" bind:value={editor.output_dir} />
                    </label>
                    <button class="btn-secondary px-3 py-1.5" onclick={() => void browseTarget(editor)}>{t("common.browse")}</button>
                  </div>
                  <div class="col-span-2 flex items-center justify-end gap-2">
                    {#if validation}<span role="status" class="mr-auto text-(--yellow)">{validation}</span>{/if}
                    <button class="btn-ghost px-2 py-1" onclick={() => editorOpen = false}>{t("common.cancel")}</button>
                    <button class="btn-primary px-3 py-1.5" disabled={!!validation} onclick={saveRule}>
                      {t(editing ? "routing.update" : "routing.create")}
                    </button>
                  </div>
                </div>
              {/if}
              {#each draft.routing_rules as rule, i (rule.id)}
                <div class="flex items-center gap-2">
                  <label class="flex min-w-0 flex-1 items-center gap-2">
                    <input type="checkbox" bind:checked={rule.enabled} disabled={editorOpen} />
                    <span class="truncate">{rule.name}</span>
                  </label>
                  <button class="btn-ghost p-1" disabled={i === 0 || editorOpen} aria-label={t("common.moveUp")}
                    onclick={() => moveRule(i, -1)}><Icon name="chevron-up" size={14} /></button>
                  <button class="btn-ghost p-1" disabled={i === draft.routing_rules.length - 1 || editorOpen} aria-label={t("common.moveDown")}
                    onclick={() => moveRule(i, 1)}><Icon name="chevron-down" size={14} /></button>
                  <button class="btn-secondary px-2 py-1" disabled={editorOpen}
                    onclick={() => { editor = { ...rule }; editorOpen = true; }}>{t("routing.edit")}</button>
                  <button class="btn-ghost px-2 py-1" disabled={editorOpen}
                    onclick={() => draft.routing_rules.splice(i, 1)}>{t("common.delete")}</button>
                </div>
              {/each}
            </section>
            <div class="grid grid-cols-1 gap-4 sm:grid-cols-3">
              <label class="flex flex-col gap-1 text-xs">
                <span class="font-semibold" style="color: var(--text-secondary);">
                  {t("settings.maxConcurrent")}
                </span>
                <input
                  type="number"
                  min="1"
                  max="4"
                  class="input-field tabular-nums px-3 py-2 text-sm"
                  bind:value={draft.max_concurrent_downloads}
                />
              </label>

              <label class="flex flex-col gap-1 text-xs">
                <span class="font-semibold" style="color: var(--text-secondary);">
                  {t("settings.concurrentFragments")}
                </span>
                <input
                  type="number"
                  min="1"
                  max="32"
                  class="input-field tabular-nums px-3 py-2 text-sm"
                  bind:value={draft.concurrent_fragments}
                />
              </label>

              <label class="flex flex-col gap-1 text-xs">
                <span class="font-semibold" style="color: var(--text-secondary);">
                  {t("settings.maxHistory")}
                </span>
                <input
                  type="number"
                  min="1"
                  max="10000"
                  class="input-field tabular-nums px-3 py-2 text-sm"
                  bind:value={draft.max_history}
                />
              </label>
            </div>

            <section class="panel-inset space-y-3 p-4 text-xs">
              <h3 class="font-semibold">{t("settings.archiveTitle")}</h3>
              <label class="flex items-center gap-2">
                <input type="checkbox" class="h-4 w-4 accent-[var(--accent)]" bind:checked={draft.use_download_archive} />
                {t("settings.archiveDefault")}
              </label>
              <div class="flex flex-wrap items-center gap-2">
                <input class="input-field min-w-48 flex-1 px-3 py-2" aria-label={t("settings.archivePath")}
                  placeholder={t("settings.archivePath")} value={draft.download_archive_path ?? ""}
                  oninput={(event) => {
                    confirmingClear = false;
                    draft.download_archive_path = event.currentTarget.value || null;
                  }} />
                <button type="button" class="btn-secondary px-3 py-2" onclick={() => {
                  confirmingClear = false;
                  void browseArchive();
                }}>{t("common.browse")}</button>
                <button type="button" class="btn-ghost px-3 py-2" disabled={!draft.download_archive_path}
                  onclick={() => {
                    confirmingClear = false;
                    draft.download_archive_path = null;
                  }}>{t("settings.archiveReset")}</button>
              </div>
              {#if pathChanged}
                <p style="color: var(--yellow)">{t("settings.archivePending")}</p>
              {/if}
              {#if archive}
                <p class="break-all" style="color: var(--text-secondary)">{t("settings.archiveActive", { path: archive.path })}</p>
                <div class="flex flex-wrap items-center gap-2">
                  <span class="badge-muted mr-auto rounded-full px-3 py-1">{t("settings.archiveCount", { count: archive.entry_count })}</span>
                  <button type="button" class="btn-secondary px-3 py-1.5"
                    onclick={() => {
                      const dir = archive!.path.replace(/[^\\/]+$/, "");
                      if (dir) void uiStore.openPath(dir);
                    }}>
                    {t("common.openFolder")}
                  </button>
                  <button type="button" class="btn-danger px-3 py-1.5" disabled={clearDisabled}
                    onclick={() => void clearArchive()}>
                    {confirmingClear ? t("common.confirmClear") : t("settings.clearArchive")}
                  </button>
                  {#if confirmingClear}
                    <button type="button" class="btn-ghost px-2 py-1.5" onclick={() => (confirmingClear = false)}>{t("common.cancel")}</button>
                  {/if}
                </div>
                {#if confirmingClear}
                  <p class="break-all" role="alert" style="color: var(--red)">{t("settings.archiveDeleteWarning", { path: archive.path })}</p>
                {/if}
              {:else if archiveError}
                <p role="alert" style="color: var(--red)">{archiveError}</p>
                <button type="button" class="btn-secondary px-3 py-1.5" onclick={() => refreshArchive++}>{t("common.retry")}</button>
              {:else if isTauriRuntime()}
                <p>{t("common.loading")}</p>
              {:else}
                <p>{t("app.browserPreviewNotice")}</p>
              {/if}
            </section>

            <AdvancedDownloadControls bind:options={draft} />

            <div class="panel-inset space-y-2.5 p-4">
              <div class="text-xs font-semibold" style="color: var(--text-primary);">
                {t("settings.defaultEmbeds")}
              </div>
              <div class="grid grid-cols-1 gap-2.5 sm:grid-cols-2 text-xs">
                <label class="flex cursor-pointer items-center gap-2" style="color: var(--text-secondary);">
                  <input type="checkbox" bind:checked={draft.embed_metadata} class="h-4 w-4 accent-[var(--accent)]" />
                  <span>{t("options.embedMetadata")}</span>
                </label>
                <label class="flex cursor-pointer items-center gap-2" style="color: var(--text-secondary);">
                  <input type="checkbox" bind:checked={draft.embed_chapters} class="h-4 w-4 accent-[var(--accent)]" />
                  <span>{t("options.embedChapters")}</span>
                </label>
                <label class="flex cursor-pointer items-center gap-2" style="color: var(--text-secondary);">
                  <input type="checkbox" bind:checked={draft.embed_thumbnail} class="h-4 w-4 accent-[var(--accent)]" />
                  <span>{t("options.embedThumbnail")}</span>
                </label>
                <label class="flex cursor-pointer items-center gap-2" style="color: var(--text-secondary);">
                  <input type="checkbox" bind:checked={draft.embed_subtitles} class="h-4 w-4 accent-[var(--accent)]" />
                  <span>{t("options.subtitles")}</span>
                </label>
                <label class="flex cursor-pointer items-center gap-2" style="color: var(--text-secondary);">
                  <input type="checkbox" bind:checked={draft.write_description} class="h-4 w-4 accent-[var(--accent)]" />
                  <span>{t("options.writeDescription")}</span>
                </label>
              </div>
              <div class="space-y-2.5 border-t pt-3 text-xs" style="border-color: var(--surface-0);">
                <h3 class="font-semibold">{t("settings.subtitleDefaults")}</h3>
                <div class="flex flex-wrap items-center gap-4">
                  <label class="flex items-center gap-2">
                    {t("options.subtitleFormat")}
                    <select class="input-field px-2 py-1.5" value={draft.subtitle_format ?? ""}
                      onchange={(e) => (draft.subtitle_format = e.currentTarget.value || null)}>
                      <option value="">{t("options.original")}</option>
                      {#each SUBTITLE_FORMATS as fmt (fmt)}
                        <option value={fmt}>{fmt.toUpperCase()}</option>
                      {/each}
                    </select>
                  </label>
                  <label class="flex cursor-pointer items-center gap-2">
                    <input type="checkbox" bind:checked={draft.subtitle_include_auto} class="h-4 w-4 accent-[var(--accent)]" />
                    {t("options.includeAuto")}
                  </label>
                  <label class="flex cursor-pointer items-center gap-2">
                    <input type="checkbox" bind:checked={draft.subtitle_embed} class="h-4 w-4 accent-[var(--accent)]" />
                    {t("options.embedSubs")}
                  </label>
                </div>
              </div>
            </div>
          </div>
        {:else if activeTab === "transcripts"}
          <div class="space-y-4">
            <div class="space-y-1.5">
              <span class="text-xs font-semibold" style="color: var(--text-secondary);">
                {t("transcripts.outputDir")}
              </span>
              <div class="flex gap-2">
                <input
                  type="text"
                  class="input-field min-w-0 flex-1 px-3 py-2 text-sm"
                  bind:value={draft.transcript_output_path}
                />
                <button
                  type="button"
                  onclick={() => void browseTranscriptPath()}
                  class="btn-secondary flex items-center gap-1.5 px-3 py-2 text-xs"
                >
                  <Icon name="folder" size={14} />
                  <span>{t("common.browse")}</span>
                </button>
              </div>
            </div>

            <div class="grid grid-cols-1 gap-3 sm:grid-cols-2">
              <label class="flex flex-col gap-1 text-xs">
                <span class="font-semibold" style="color: var(--text-secondary);">
                  {t("transcripts.languages")}
                </span>
                <input
                  type="text"
                  class="input-field px-3 py-2 text-sm"
                  bind:value={draft.transcript_languages}
                />
              </label>

              <label class="flex flex-col gap-1 text-xs">
                <span class="font-semibold" style="color: var(--text-secondary);">
                  {t("transcripts.outputFormat")}
                </span>
                <select class="input-field px-3 py-2 text-sm" bind:value={draft.transcript_output_format}>
                  {#each TRANSCRIPT_OUTPUT_FORMATS as fmt (fmt)}
                    <option value={fmt}>
                      {fmt === "both"
                        ? t("transcripts.formatBoth")
                        : fmt === "txt"
                          ? t("transcripts.formatTxt")
                          : t("transcripts.formatMd")}
                    </option>
                  {/each}
                </select>
              </label>
            </div>

            <div class="panel-inset grid grid-cols-1 gap-2.5 p-4 text-xs sm:grid-cols-2">
              <label class="flex cursor-pointer items-center gap-2" style="color: var(--text-secondary);">
                <input type="checkbox" bind:checked={draft.transcript_timestamps} class="h-4 w-4 accent-[var(--accent)]" />
                <span>{t("transcripts.timestamps")}</span>
              </label>
              <label class="flex cursor-pointer items-center gap-2" style="color: var(--text-secondary);">
                <input type="checkbox" bind:checked={draft.transcript_metadata_only} class="h-4 w-4 accent-[var(--accent)]" />
                <span>{t("transcripts.metadataOnly")}</span>
              </label>
              <label class="flex cursor-pointer items-center gap-2" style="color: var(--text-secondary);">
                <input
                  type="checkbox"
                  bind:checked={draft.transcript_auto_fallback}
                  disabled={draft.transcript_manual_only}
                  class="h-4 w-4 accent-[var(--accent)]"
                />
                <span>{t("transcripts.autoFallback")}</span>
              </label>
              <label class="flex cursor-pointer items-center gap-2" style="color: var(--text-secondary);">
                <input type="checkbox" bind:checked={draft.transcript_manual_only} class="h-4 w-4 accent-[var(--accent)]" />
                <span>{t("transcripts.manualOnly")}</span>
              </label>
              <label class="flex cursor-pointer items-center gap-2" style="color: var(--text-secondary);">
                <input type="checkbox" bind:checked={draft.transcript_keep_cues} class="h-4 w-4 accent-[var(--accent)]" />
                <span>{t("transcripts.keepCues")}</span>
              </label>
            </div>

            <div class="grid grid-cols-2 gap-3 sm:grid-cols-4">
              <label class="flex flex-col gap-1 text-xs">
                <span class="font-medium" style="color: var(--text-secondary);">{t("transcripts.retries")}</span>
                <input type="number" min="1" max="20" class="input-field tabular-nums px-2.5 py-2 text-sm" bind:value={draft.transcript_retries} />
              </label>
              <label class="flex flex-col gap-1 text-xs">
                <span class="font-medium" style="color: var(--text-secondary);">{t("transcripts.retryDelay")}</span>
                <input type="number" min="0" step="0.5" class="input-field tabular-nums px-2.5 py-2 text-sm" bind:value={draft.transcript_retry_delay} />
              </label>
              <label class="flex flex-col gap-1 text-xs">
                <span class="font-medium" style="color: var(--text-secondary);">{t("transcripts.delay")}</span>
                <input type="number" min="0" step="0.1" class="input-field tabular-nums px-2.5 py-2 text-sm" bind:value={draft.transcript_delay} />
              </label>
              <label class="flex flex-col gap-1 text-xs">
                <span class="font-medium" style="color: var(--text-secondary);">{t("transcripts.progressInterval")}</span>
                <input type="number" min="1" max="1000" class="input-field tabular-nums px-2.5 py-2 text-sm" bind:value={draft.transcript_progress_interval} />
              </label>
            </div>

            <fieldset class="panel-inset min-w-0 space-y-3 p-3.5 text-xs">
              <legend class="px-1 font-semibold">{t("speech.title")}</legend>
              <p style="color: var(--text-secondary);">{t("speech.description")}</p>
              <SpeechFallback bind:checked={draft.transcript_speech_fallback} settings />
              {#if speechStore.status}
                {@const status = speechStore.status}
                {#each status.models as model (model.id)}
                  {@const label = t(model.id === "large" ? "speech.large" : "speech.small")}
                  <div class="flex flex-wrap items-center gap-2">
                    <label class="mr-auto flex cursor-pointer items-center gap-2">
                      <input type="radio" name="speech_model" value={model.id} bind:group={draft.speech_model}
                        class="h-4 w-4 accent-[var(--accent)]" />
                      <span class="font-medium">{label}</span>
                      <span style="color: var(--text-muted);">{formatBytes(model.size_bytes)}</span>
                    </label>
                    {#if speechStore.installing === model.id}
                      {@const progress = speechStore.progress}
                      <div class="min-w-36 flex-1 space-y-1">
                        <progress class="block h-2 w-full accent-[var(--accent)]" aria-label={label}
                          max={progress?.total ?? 1} value={progress?.received}></progress>
                        <span class="block truncate tabular-nums" style="color: var(--text-secondary);">
                          {#if progress}
                            {progress.file} · {progress.verifying ? t("tools.verifyingUpdate") :
                              formatBytes(progress.received) + " / " + formatBytes(progress.total)}
                          {:else}
                            {t("speech.preparing")}
                          {/if}
                        </span>
                      </div>
                      <button type="button" class="btn-secondary px-3 py-1.5" aria-label={t("common.cancel") + " " + label}
                        onclick={() => void speechStore.cancel()}>{t("common.cancel")}</button>
                    {:else}
                      {#if model.installed}
                        <span class="text-(--green)">{t("speech.installed")}</span>
                      {/if}
                      {@const action = model.installed ? t("common.remove") : t("speech.download")}
                      <button type="button" class="btn-secondary px-3 py-1.5" aria-label={action + " " + label}
                        disabled={!!speechStore.installing || speechStore.removing}
                        onclick={() => void speechStore.change(model.id, model.installed ? "remove" : "download")}>
                        {action}
                      </button>
                    {/if}
                  </div>
                {/each}
                {#if status.runtime_missing.length}
                  <p class="break-words text-(--yellow)" role="status">
                    {t("speech.runtime", { files: status.runtime_missing.join(", ") })}
                    <button type="button" class="text-(--accent) underline"
                      onclick={() => void uiStore.openUrl("https://aka.ms/vs/17/release/vc_redist.x64.exe")}>
                      {t("speech.runtimeLink")}
                    </button>
                  </p>
                {/if}
              {/if}
              {#if speechStore.error}
                <p role="alert" class="break-words text-(--red)">{t("speech.error", { error: speechStore.error })}</p>
              {/if}
            </fieldset>
          </div>
        {:else if activeTab === "tools"}
          {@const update = toolsStore.appUpdate}
          <div class="space-y-4">
            <section class="panel-inset space-y-3 p-3.5 text-xs">
              <div class="flex flex-wrap items-center justify-between gap-2">
                <div class="flex flex-wrap items-center gap-2">
                  <h3 class="font-semibold">{t("tools.appUpdates")}</h3>
                  <span style="color: var(--text-muted);">v{uiStore.appInfo?.version ?? update?.current_version ?? "3.6.3"}</span>
                  {#if update?.update_available}
                    <span class="badge-accent rounded-full px-2 py-1">
                      {t("tools.newVersion")} · v{update.latest_version}
                    </span>
                  {:else if update}
                    <span class="rounded-full px-2 py-1" style="color: var(--green);">
                      {t("tools.upToDate")}
                    </span>
                  {/if}
                </div>
                <button
                  type="button"
                  class="btn-primary flex items-center gap-1.5 px-3 py-2"
                  onclick={() => void toolsStore.checkAppUpdate()}
                  disabled={toolsStore.checkingAppUpdate || toolsStore.downloadingAppUpdate || toolsStore.launchingAppUpdate}
                >
                  <Icon name="refresh" size={13} />
                  {toolsStore.checkingAppUpdate ? t("tools.checkingAppUpdate") : t("tools.checkAppUpdate")}
                </button>
              </div>
              {#if toolsStore.appUpdateError}
                <p class="rounded-lg bg-red-500/10 p-2 break-words" style="color: var(--red);" role="alert">
                  {toolsStore.appUpdateError}
                </p>
              {:else if update?.update_available}
                {@const progress = toolsStore.appUpdateProgress}
                <div class="flex flex-wrap gap-2">
                  <button type="button" class="btn-primary flex items-center gap-1.5 px-3 py-1.5"
                    disabled={!update.installer_url || (!update.checksum_url && !update.installer_sha256) ||
                      toolsStore.downloadingAppUpdate || toolsStore.launchingAppUpdate}
                    onclick={() => void toolsStore.downloadAppUpdate()}>
                    <Icon name="shield" size={14} />
                    {t("tools.downloadVerify")}
                  </button>
                  {#each [
                    { label: t("tools.releasePage"), url: update.release_url },
                    { label: t("tools.downloadInstaller"), url: update.installer_url },
                    { label: t("tools.checksum"), url: update.checksum_url },
                  ] as link (link.label)}
                    {#if link.url}
                      <button
                        type="button"
                        class="btn-secondary flex items-center gap-1.5 px-2.5 py-1.5"
                        onclick={() => void uiStore.openUrl(link.url!)}
                      >
                        <Icon name="external" size={12} />
                        {link.label}
                      </button>
                    {/if}
                  {/each}
                </div>
                {#if toolsStore.downloadingAppUpdate && progress}
                  <div class="flex items-center gap-3">
                    <div class="min-w-0 flex-1 space-y-1.5 tabular-nums" role="status">
                      {#if progress.verifying}
                        {t("tools.verifyingUpdate")}
                      {:else}
                        <div class="flex items-center justify-between gap-2">
                          <span>{t("tools.downloadingUpdate")} {#if progress.totalBytes}{Math.round(progress.percent)}%{/if}</span>
                          <span>{formatBytes(progress.downloadedBytes)}{progress.totalBytes !== null ? " / " + formatBytes(progress.totalBytes) : ""}</span>
                        </div>
                        <progress class="h-2 w-full accent-[var(--accent)]" max="100" value={progress.totalBytes ? progress.percent : undefined}
                          aria-label={t("tools.downloadingUpdate")}></progress>
                      {/if}
                    </div>
                    <button type="button" class="btn-secondary px-3 py-1.5" onclick={() => void toolsStore.cancelAppUpdateDownload()}>
                      {t("common.cancel")}
                    </button>
                  </div>
                {/if}
                {#if toolsStore.appUpdateDownloadError}
                  <p class="rounded-lg bg-red-500/10 p-2 break-words" style="color: var(--red);" role="alert">
                    {toolsStore.appUpdateDownloadError}
                  </p>
                {/if}
                {#if verified}
                  {@const installer = verified}
                  {@const folder = installerFolder(installer.path)}
                  <div class="space-y-2 rounded-lg border p-3"
                    style="border-color: rgba(var(--green-rgb), .4); background: rgba(var(--green-rgb), .08);">
                    <div class="flex items-center gap-1.5 font-semibold" style="color: var(--green);">
                      <Icon name="check" size={14} />
                      {t("tools.updateVerified", { version: installer.version })}
                    </div>
                    <div class="flex items-center gap-2">
                      <code class="select-all break-all text-[11px]">{installer.sha256}</code>
                      <button type="button" class="btn-ghost shrink-0 p-1" aria-label={t("common.copy")}
                        onclick={() => void copyDigest(installer.sha256)}><Icon name="copy" size={14} /></button>
                    </div>
                    <p class="select-text break-all font-mono text-[11px]">{installer.path}</p>
                    {#if confirmingInstall}
                      <p class="rounded-lg bg-red-500/10 p-2" style="color: var(--red);" role="alert">
                        {t("tools.activeJobsWarning")}
                      </p>
                    {/if}
                    <div class="flex flex-wrap items-center gap-2">
                      <button type="button" class="btn-secondary px-3 py-1.5" disabled={!folder}
                        onclick={() => void uiStore.openPath(folder)}>{t("common.openFolder")}</button>
                      <button type="button" class="btn-primary px-3 py-1.5" onclick={launchInstaller}
                        disabled={toolsStore.launchingAppUpdate || toolsStore.downloadingAppUpdate}>
                        {confirmingInstall ? t("tools.confirmInstall") : t("tools.launchInstaller")}
                      </button>
                      {#if confirmingInstall}
                        <button type="button" class="btn-ghost px-3 py-1.5" onclick={() => (confirmingInstall = false)}>
                          {t("common.cancel")}
                        </button>
                      {/if}
                    </div>
                  </div>
                {:else if update.installer_sha256}
                  <div class="flex items-center gap-2" style="color: var(--text-secondary);">
                    <span>SHA256</span>
                    <code class="select-all break-all text-[11px]">{update.installer_sha256}</code>
                    <button
                      type="button"
                      class="btn-ghost shrink-0 p-1"
                      aria-label={t("common.copy")}
                      onclick={() => void copyDigest(update.installer_sha256!)}
                    ><Icon name="copy" size={14} /></button>
                  </div>
                {/if}
              {/if}
            </section>
            <div class="panel-inset flex flex-wrap items-center justify-between gap-2 p-3.5 text-xs">
              <div class="min-w-0 max-w-full flex-1">
                <div class="font-semibold" style="color: var(--text-secondary);">
                  {t("settings.managedBinDir")}
                </div>
                <div class="mt-0.5 truncate font-mono text-[11px]" style="color: var(--text-muted);">
                  {toolsStore.report?.managed_bin_dir ?? "%APPDATA%/RPMsMediaTool/bin"}
                </div>
              </div>
              <div class="flex items-center gap-2">
                {#if toolsStore.report?.managed_bin_dir}
                  <button
                    type="button"
                    onclick={() => void uiStore.openPath(toolsStore.report!.managed_bin_dir)}
                    class="btn-secondary flex items-center gap-1.5 px-2.5 py-1.5 text-xs"
                  >
                    <Icon name="folder-open" size={13} />
                    <span>{t("common.openFolder")}</span>
                  </button>
                {/if}
                <button
                  type="button"
                  disabled={toolsStore.loading}
                  onclick={() => void toolsStore.refresh()}
                  class="btn-secondary flex items-center gap-1.5 px-2.5 py-1.5 text-xs"
                >
                  <Icon name="refresh" size={13} class={toolsStore.loading ? "animate-spin-smooth" : ""} />
                  <span>{t("common.refresh")}</span>
                </button>
              </div>
            </div>

            <label class="flex cursor-pointer items-start gap-3 text-xs">
              <input type="checkbox" bind:checked={draft.check_app_updates}
                class="mt-0.5 h-4 w-4 shrink-0 accent-[var(--accent)]" />
              <span>
                <span class="block font-semibold">{t("settings.checkAppUpdates")}</span>
                <span class="block text-[11px]" style="color: var(--text-muted);">{t("settings.checkYtdlpUpdatesDesc")}</span>
              </span>
            </label>

            <label class="flex cursor-pointer items-start gap-3 text-xs">
              <input type="checkbox" bind:checked={draft.check_ytdlp_updates}
                class="mt-0.5 h-4 w-4 shrink-0 accent-[var(--accent)]" />
              <span>
                <span class="block font-semibold">{t("settings.checkYtdlpUpdates")}</span>
                <span class="block text-[11px]" style="color: var(--text-muted);">{t("settings.checkYtdlpUpdatesDesc")}</span>
              </span>
            </label>

            <div class="space-y-2.5">
              {#each ALL_TOOLS as toolName (toolName)}
                {@const status = toolsStore.tools.find((x) => x.tool === toolName)}
                {@const busy = toolsStore.isInstalling(toolName)}
                <div
                  class="rounded-xl border p-3.5"
                  style="background-color: var(--bg-base); border-color: var(--surface-0);"
                >
                  <div class="flex flex-wrap items-center justify-between gap-2">
                    <div class="flex min-w-0 flex-wrap items-center gap-2">
                      <span class="font-mono text-sm font-bold" style="color: var(--text-primary);">
                        {toolName}
                      </span>
                      <span
                        class="rounded-full px-2 py-0.5 text-[11px] font-semibold"
                        class:badge-green={status?.available}
                        class:badge-red={!status?.available}
                      >
                        {status?.available ? t("tools.available") : t("tools.missing")}
                      </span>
                      {#if status?.source}
                        <span class="badge-muted rounded-full px-2 py-0.5 text-[10px]">
                          {sourceLabel(status.source)}
                        </span>
                      {/if}
                      {#if status?.version}
                        <span class="font-mono text-xs" style="color: var(--text-secondary);">
                          {status.version}
                        </span>
                      {/if}
                    </div>

                    <button
                      type="button"
                      disabled={busy || toolsStore.isAnyInstalling}
                      onclick={() => void toolsStore.install(toolName)}
                      class={status?.available ? "btn-secondary flex items-center gap-1.5 px-3 py-1.5 text-xs" : "btn-primary flex items-center gap-1.5 px-3 py-1.5 text-xs"}
                    >
                      <Icon
                        name={busy ? "refresh" : "shield"}
                        size={13}
                        class={busy ? "animate-spin-smooth" : ""}
                      />
                      <span>
                        {busy
                          ? t("tools.installing", { tool: toolName })
                          : status?.available
                            ? t("tools.reinstall")
                            : t("tools.install", { tool: toolName })}
                      </span>
                    </button>
                  </div>

                  {#if status?.path}
                    <div class="mt-1.5 truncate font-mono text-[11px]" style="color: var(--text-muted);">
                      {status.path}
                    </div>
                  {/if}
                  {#if status?.error}
                    <div class="mt-1 text-xs" style="color: var(--red);">
                      {status.error}
                    </div>
                  {/if}

                  <!-- Optional custom path override -->
                  <div class="mt-2.5 flex gap-2">
                    <input
                      type="text"
                      class="input-field min-w-0 flex-1 px-2.5 py-1.5 font-mono text-xs"
                      placeholder={t("settings.customPathPlaceholder")}
                      value={draft.custom_tool_paths[toolName] ?? ""}
                      oninput={(e) =>
                        updateCustomToolPath(toolName, (e.currentTarget as HTMLInputElement).value)}
                    />
                    <button
                      type="button"
                      onclick={() => void browseCustomTool(toolName)}
                      class="btn-secondary px-2.5 py-1.5 text-xs"
                    >
                      {t("common.browse")}
                    </button>
                  </div>
                </div>
              {/each}
            </div>
          </div>
        {/if}
      </div>

      <!-- Footer -->
      <div class="flex flex-wrap items-center justify-between gap-2 border-t px-5 py-3.5" style="border-color: var(--surface-0);">
        <button type="button" onclick={resetToDefaults} class="btn-ghost px-3 py-2 text-xs">
          {t("settings.resetDefaults")}
        </button>

        <div class="flex items-center gap-2">
          <button type="button" onclick={closeAndRevert} class="btn-secondary px-4 py-2 text-xs">
            {t("common.cancel")}
          </button>
          <button
            type="button"
            disabled={settingsStore.saving || clearing || bundleBusy || editorOpen}
            onclick={() => void saveAll()}
            class="btn-primary px-5 py-2 text-xs"
          >
            {settingsStore.saving ? t("common.saving") : t("common.save")}
          </button>
        </div>
      </div>
    </div>
  </div>
{/if}
