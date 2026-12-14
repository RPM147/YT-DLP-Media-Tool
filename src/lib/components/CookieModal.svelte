<script lang="ts">
  import { untrack } from "svelte";
  import {
    SUPPORTED_BROWSERS,
    pickFile,
    type CookieSource,
  } from "../api";
  import { t } from "../i18n/index.svelte";
  import { toastStore, uiStore } from "../stores";
  import Icon from "./Icon.svelte";

  let open = $derived(uiStore.cookieModalOpen);
  let mode = $state<"none" | "browser" | "file">("none");
  let selectedBrowser = $state<string>("chrome");
  let selectedProfile = $state<string>("");
  let cookieFilePath = $state<string>("");
  let initializedForOpen = false;
  let userPickedBrowser = false;

  $effect(() => {
    if (uiStore.cookieModalOpen) {
      if (!initializedForOpen) {
        const current = untrack(() => uiStore.cookieSource);
        const profiles = untrack(() => uiStore.browserProfiles);
        mode = current.kind;
        userPickedBrowser = false;
        if (current.kind === "browser") {
          selectedBrowser = current.browser;
          selectedProfile = current.profile ?? "";
          userPickedBrowser = true;
        } else if (current.kind === "file") {
          cookieFilePath = current.path;
        } else {
          selectedProfile = "";
          const firstDetected = profiles.find((b) => b.detected);
          if (firstDetected) {
            selectedBrowser = firstDetected.browser;
          }
        }
        initializedForOpen = true;
      }
    } else {
      initializedForOpen = false;
      userPickedBrowser = false;
    }
  });

  // If browser scan finishes after modal opened and user hasn't picked a browser yet,
  // default selectedBrowser to the first detected browser without touching `mode` or form inputs.
  $effect(() => {
    if (uiStore.cookieModalOpen && !userPickedBrowser) {
      const firstDetected = uiStore.browserProfiles.find((b) => b.detected);
      if (firstDetected) {
        selectedBrowser = firstDetected.browser;
      }
    }
  });

  let activeBrowserInfo = $derived(
    uiStore.browserProfiles.find((b) => b.browser === selectedBrowser) ?? null
  );

  async function browseCookieFile() {
    const picked = await pickFile(
      t("cookies.filePath"),
      [{ name: "Cookies File", extensions: ["txt"] }],
      cookieFilePath || undefined
    );
    if (picked) {
      cookieFilePath = picked;
    }
  }

  async function applyCookies() {
    let next: CookieSource;
    if (mode === "browser") {
      next = {
        kind: "browser",
        browser: selectedBrowser,
        profile: selectedProfile.trim() || null,
      };
    } else if (mode === "file") {
      const trimmed = cookieFilePath.trim();
      if (!trimmed) {
        toastStore.warning(t("cookies.filePlaceholder"));
        return;
      }
      next = { kind: "file", path: trimmed };
    } else {
      next = { kind: "none" };
    }

    const ok = await uiStore.setCookieSource(next);
    if (ok) {
      toastStore.success(
        t("cookies.savedToast", {
          label: next.kind === "none" ? t("common.none") : uiStore.cookieLabel,
        })
      );
    }
    uiStore.closeCookieModal();
  }
</script>

{#if open}
  <div
    class="fixed inset-0 z-50 flex items-center justify-center bg-black/60 p-4 backdrop-blur-xs"
    role="dialog"
    aria-modal="true"
    aria-labelledby="cookie-modal-title"
  >
    <div
      class="flex max-h-[85vh] w-full max-w-xl flex-col overflow-hidden rounded-2xl border"
      style="background-color: var(--bg-mantle); border-color: var(--surface-1); box-shadow: var(--shadow-modal);"
    >
      <!-- Header -->
      <div class="flex items-start justify-between gap-3 border-b px-5 py-4" style="border-color: var(--surface-0);">
        <div class="flex items-start gap-3">
          <div
            class="mt-0.5 flex h-9 w-9 shrink-0 items-center justify-center rounded-xl"
            style="background-color: rgba(var(--accent-rgb), 0.16); color: var(--accent);"
          >
            <Icon name="cookie" size={18} />
          </div>
          <div>
            <h2 id="cookie-modal-title" class="text-base font-bold" style="color: var(--text-primary);">
              {t("cookies.title")}
            </h2>
            <p class="mt-0.5 text-xs" style="color: var(--text-muted);">
              {t("cookies.subtitle")}
            </p>
          </div>
        </div>
        <button
          type="button"
          onclick={() => uiStore.closeCookieModal()}
          aria-label={t("common.close")}
          class="btn-ghost p-1.5"
        >
          <Icon name="x" size={16} />
        </button>
      </div>

      <!-- Body -->
      <div class="flex-1 space-y-4 overflow-y-auto p-5">
        <!-- Mode Selector -->
        <div class="grid grid-cols-1 gap-2 sm:grid-cols-3">
          {#each [
            { id: "none", title: t("cookies.modeNone"), desc: t("cookies.modeNoneDesc") },
            { id: "browser", title: t("cookies.modeBrowser"), desc: t("cookies.modeBrowserDesc") },
            { id: "file", title: t("cookies.modeFile"), desc: t("cookies.modeFileDesc") },
          ] as opt (opt.id)}
            {@const active = mode === opt.id}
            <button
              type="button"
              onclick={() => {
                mode = opt.id as "none" | "browser" | "file";
              }}
              class="cursor-pointer rounded-xl border p-3 text-left transition-colors"
              style={active
                ? "background-color: rgba(var(--accent-rgb), 0.14); border-color: var(--accent);"
                : "background-color: var(--bg-crust); border-color: var(--surface-0);"}
            >
              <div class="text-xs font-semibold" style={active ? "color: var(--accent);" : "color: var(--text-primary);"}>
                {opt.title}
              </div>
              <div class="mt-1 text-[11px] leading-snug" style="color: var(--text-muted);">
                {opt.desc}
              </div>
            </button>
          {/each}
        </div>

        {#if mode === "browser"}
          <div class="panel-inset space-y-3 p-4">
            <div class="flex items-center justify-between">
              <span class="text-xs font-semibold" style="color: var(--text-secondary);">
                {t("cookies.browser")}
              </span>
              <button
                type="button"
                onclick={() => void uiStore.refreshBrowserProfiles()}
                disabled={uiStore.loadingBrowsers}
                class="btn-ghost flex items-center gap-1 px-2 py-1 text-xs"
              >
                <Icon
                  name="refresh"
                  size={12}
                  class={uiStore.loadingBrowsers ? "animate-spin-smooth" : ""}
                />
                <span>{t("cookies.refreshBrowsers")}</span>
              </button>
            </div>

            <div class="grid grid-cols-2 gap-2 sm:grid-cols-4">
              {#each SUPPORTED_BROWSERS as browser (browser)}
                {@const info = uiStore.browserProfiles.find((p) => p.browser === browser)}
                {@const isSelected = selectedBrowser === browser}
                <button
                  type="button"
                  onclick={() => {
                    selectedBrowser = browser;
                    selectedProfile = "";
                    userPickedBrowser = true;
                  }}
                  class="flex cursor-pointer flex-col items-start rounded-lg border px-2.5 py-2 text-left transition-colors"
                  style={isSelected
                    ? "background-color: rgba(var(--accent-rgb), 0.16); border-color: var(--accent);"
                    : "background-color: var(--bg-mantle); border-color: var(--surface-0);"}
                >
                  <span class="text-xs font-semibold capitalize" style="color: var(--text-primary);">
                    {browser}
                  </span>
                  <span
                    class="mt-0.5 text-[10px]"
                    style={info?.detected ? "color: var(--green);" : "color: var(--text-muted);"}
                  >
                    {info?.detected ? t("cookies.detected") : t("cookies.notDetected")}
                  </span>
                </button>
              {/each}
            </div>

            <label class="flex flex-col gap-1 text-xs">
              <span class="font-medium" style="color: var(--text-secondary);">
                {t("cookies.profile")}
              </span>
              {#if activeBrowserInfo && activeBrowserInfo.profiles.length > 0}
                <select class="input-field px-3 py-2 text-sm" bind:value={selectedProfile}>
                  <option value="">{t("cookies.profileDefault")}</option>
                  {#each activeBrowserInfo.profiles as profile (profile)}
                    <option value={profile}>{profile}</option>
                  {/each}
                </select>
              {:else}
                <input
                  type="text"
                  class="input-field px-3 py-2 text-sm"
                  placeholder={t("cookies.profileDefault")}
                  bind:value={selectedProfile}
                />
              {/if}
            </label>
          </div>
        {:else if mode === "file"}
          <div class="panel-inset space-y-2 p-4">
            <span class="text-xs font-semibold" style="color: var(--text-secondary);">
              {t("cookies.filePath")}
            </span>
            <div class="flex gap-2">
              <input
                type="text"
                class="input-field min-w-0 flex-1 px-3 py-2 text-sm"
                placeholder={t("cookies.filePlaceholder")}
                bind:value={cookieFilePath}
              />
              <button
                type="button"
                onclick={() => void browseCookieFile()}
                class="btn-secondary flex shrink-0 items-center gap-1.5 px-3 py-2 text-xs"
              >
                <Icon name="folder" size={14} />
                <span>{t("common.browse")}</span>
              </button>
            </div>
          </div>
        {/if}
      </div>

      <!-- Footer -->
      <div class="flex items-center justify-end gap-2 border-t px-5 py-3.5" style="border-color: var(--surface-0);">
        <button
          type="button"
          onclick={() => uiStore.closeCookieModal()}
          class="btn-secondary px-4 py-2 text-xs"
        >
          {t("common.cancel")}
        </button>
        <button type="button" onclick={applyCookies} class="btn-primary px-4 py-2 text-xs">
          {t("common.apply")}
        </button>
      </div>
    </div>
  </div>
{/if}
