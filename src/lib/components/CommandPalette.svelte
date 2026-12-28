<script lang="ts">
  import { studioMediaExists, type HistoryEntry } from "../api";
  import { t } from "../i18n/index.svelte";
  import { builtinPresets } from "../presets";
  import {
    clipboardStore, downloadsStore, historyStore, queueStore, settingsStore, studioStore,
    toastStore, toolsStore, transcriptsStore, uiStore,
  } from "../stores";
  import { isStudioMediaPath } from "../utils/format";
  import { includesIgnoreCase } from "../utils/routing";
  import Icon from "./Icon.svelte";

  type Command = { group: string; label: string; run: () => void };
  let results = $state<HTMLDivElement>();
  let query = $state("");
  let active = $state(0);

  async function openHistory(entry: HistoryEntry) {
    const path = historyStore.missingIds.has(entry.id) ? null : entry.file_path;
    if (path && isStudioMediaPath(path) && await studioMediaExists(path).catch(() => false)) {
      uiStore.sendToStudio(path);
    } else {
      downloadsStore.setUrl(entry.url);
      uiStore.navigate("download");
    }
  }

  let commands = $derived.by(() => {
    if (!uiStore.commandPaletteOpen) return [];
    const list: Command[] = [];
    let group = t("palette.pages");
    const add = (label: string, run: () => void) => list.push({ group, label, run });
    for (const page of ["download", "queue", "search", "transcripts", "watch", "studio", "player", "history", "logs"] as const) {
      add(t(`nav.${page}`), () => uiStore.navigate(page));
    }
    for (const tab of ["trim", "audio", "subtitles", "compress", "merge"] as const) {
      add(t("nav.studio") + " · " + t(`studio.${tab === "audio" ? "extract" : tab}`), () => {
        if (studioStore.isActive) return toastStore.warning(t("studio.busy"));
        studioStore.activeTab = tab;
        uiStore.navigate("studio");
      });
    }
    group = t("palette.actions");
    if (queueStore.summary.running) add(t("queue.stop"), () => void queueStore.stop());
    else add(t("queue.start"), () => void queueStore.start());
    add(t("nav.switchTheme"), () => void settingsStore.toggleThemeMode());
    add(t("nav.switchLanguage"), () => void settingsStore.setAppLanguage(settingsStore.data.language === "tr" ? "en" : "tr"));
    const watching = settingsStore.data.clipboard_watcher_enabled;
    add(t(watching ? "clipboard.disable" : "clipboard.title"), () => void clipboardStore.setEnabled(!watching));
    add(t("nav.cookies"), () => uiStore.openCookieModal());
    const settings = t("nav.settings") + " · ";
    add(settings + t("settings.tabGeneral"), () => uiStore.openSettings());
    add(settings + t("backup.title"), () => uiStore.openSettings("general", "backup"));
    add(settings + t("routing.title"), () => uiStore.openSettings("advanced", "routing"));
    add(settings + t("settings.tabTools"), () => uiStore.openSettings("tools"));
    add(t("tools.checkAppUpdate"), () => {
      uiStore.openSettings("tools");
      if (!toolsStore.checkingAppUpdate && !toolsStore.downloadingAppUpdate && !toolsStore.launchingAppUpdate)
        void toolsStore.checkAppUpdate();
    });

    group = t("palette.presets");
    if (!downloadsStore.isActive) {
      for (const preset of [...builtinPresets(), ...settingsStore.data.download_presets]) {
        add(preset.name, () => {
          downloadsStore.applyPreset(preset);
          uiStore.navigate("download");
          toastStore.success(t("palette.applied", { name: preset.name }));
        });
      }
    }
    group = t("palette.history");
    for (const entry of historyStore.entries.slice(0, 15)) {
      add(entry.title || entry.url, () => void openHistory(entry));
    }
    group = t("nav.transcripts");
    for (const file of transcriptsStore.previewFiles) {
      add(file.title || file.path, () => {
        transcriptsStore.activeTab = "preview";
        uiStore.navigate("transcripts");
        void transcriptsStore.openPreviewFile(file.path, null);
      });
    }
    return list;
  });

  let filtered = $derived(commands.filter(c => includesIgnoreCase(c.group + " " + c.label, query.trim())));
  let selected = $derived(Math.min(active, filtered.length - 1));

  function execute(command: Command) {
    uiStore.closeCommandPalette();
    command.run();
  }

  function onKey(event: KeyboardEvent) {
    if (event.isComposing) return;
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      uiStore.closeCommandPalette();
    } else if (event.key === "Enter" && filtered[selected]) {
      event.preventDefault();
      execute(filtered[selected]);
    } else if (filtered.length && (event.key === "ArrowDown" || event.key === "ArrowUp")) {
      event.preventDefault();
      active = (selected + (event.key === "ArrowDown" ? 1 : -1) + filtered.length) % filtered.length;
      document.getElementById("command-" + active)?.scrollIntoView?.({ block: "nearest" });
    }
  }

  function show(dialog: HTMLDialogElement) {
    query = "";
    active = 0;
    if (dialog.showModal) dialog.showModal();
    else dialog.open = true;
    dialog.querySelector("input")?.focus();
    return { destroy: () => dialog.close?.() };
  }
</script>

{#if uiStore.commandPaletteOpen}
  <!-- svelte-ignore a11y_no_redundant_roles (explicit dialog role for assistive clients) -->
  <dialog use:show role="dialog" aria-modal="true" aria-label={t("palette.title")}
    class="panel-card mx-auto mt-[12vh] w-[min(92vw,36rem)] backdrop:bg-black/60"
    style="color: var(--text-primary); box-shadow: var(--shadow-modal)"
    oncancel={() => uiStore.closeCommandPalette()}
    onclick={e => { if (e.target === e.currentTarget) uiStore.closeCommandPalette(); }}>
    <div>
      <div class="flex items-center gap-3 border-b border-(--surface-0) px-4 py-3">
        <Icon name="search" size={18} />
        <input class="min-w-0 flex-1 bg-transparent text-sm outline-none" role="combobox"
          aria-label={t("palette.search")} placeholder={t("palette.search")} aria-expanded="true"
          aria-controls="command-results" aria-activedescendant={selected >= 0 ? "command-" + selected : undefined}
          bind:value={query} oninput={() => { active = 0; if (results) results.scrollTop = 0; }} onkeydown={onKey} />
        <button aria-label={t("common.close")} onclick={() => uiStore.closeCommandPalette()}><Icon name="x" size={16} /></button>
      </div>
      <div bind:this={results} id="command-results" role="listbox" aria-label={t("palette.title")} class="max-h-[58vh] overflow-y-auto p-2">
        {#each filtered as command, i}
          {#if command.group !== filtered[i - 1]?.group}
            <div role="presentation" class="px-3 pt-3 pb-1 text-xs font-semibold text-(--text-muted)">{command.group}</div>
          {/if}
          <button role="option" tabindex="-1" id={"command-" + i} aria-selected={selected === i}
            class="block w-full truncate rounded-lg px-3 py-2 text-left text-sm hover:bg-white/10 aria-selected:bg-(--accent) aria-selected:text-(--on-accent)"
            onclick={() => execute(command)}>{command.label}</button>
        {:else}
          <p class="p-4 text-center text-sm">{t("palette.empty")}</p>
        {/each}
      </div>
    </div>
  </dialog>
{/if}
