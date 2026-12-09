<script lang="ts">
  import { fetchAppInfo, formatAppBanner, type AppInfo } from "./lib/appInfo";

  let appInfo = $state<AppInfo | null>(null);
  let theme = $state<"mocha" | "latte">("mocha");
  let error = $state<string | null>(null);

  $effect(() => {
    document.documentElement.setAttribute("data-theme", theme);
  });

  $effect(() => {
    let active = true;
    fetchAppInfo()
      .then((info) => {
        if (active) appInfo = info;
      })
      .catch((err: unknown) => {
        if (active) {
          error = err instanceof Error ? err.message : String(err);
        }
      });

    return () => {
      active = false;
    };
  });

  function toggleTheme() {
    theme = theme === "mocha" ? "latte" : "mocha";
  }
</script>

<main class="flex h-full flex-col items-center justify-center p-8">
  <section
    class="w-full max-w-xl rounded-2xl border p-8 shadow-lg"
    style="background-color: var(--bg-mantle); border-color: var(--surface-0);"
  >
    <div class="flex items-center justify-between gap-4">
      <div>
        <p class="text-xs font-semibold uppercase tracking-widest" style="color: var(--accent);">
          Tauri v2 • Rust • Svelte 5
        </p>
        <h1 class="mt-1 text-2xl font-bold">RPM's Media Tool</h1>
      </div>

      <button
        type="button"
        onclick={toggleTheme}
        class="cursor-pointer rounded-lg px-3 py-1.5 text-sm font-medium transition-opacity hover:opacity-90"
        style="background-color: var(--surface-0); color: var(--text-primary);"
      >
        {theme === "mocha" ? "Catppuccin Latte" : "Catppuccin Mocha"}
      </button>
    </div>

    <p class="mt-4 text-sm" style="color: var(--text-secondary);">
      Phase 0 base scaffold is ready. Rust backend, MSVC toolchain, and Svelte 5 frontend are connected.
    </p>

    <div
      class="mt-6 rounded-xl border p-4 text-sm"
      style="background-color: var(--bg-crust); border-color: var(--surface-0);"
    >
      {#if appInfo}
        <p class="font-medium" style="color: var(--green);">
          {formatAppBanner(appInfo)}
        </p>
        <p class="mt-1 text-xs" style="color: var(--text-muted);">
          AppID: {appInfo.app_id}
        </p>
      {:else if error}
        <p style="color: var(--yellow);">
          Browser preview mode (Tauri runtime not attached): {error}
        </p>
      {:else}
        <p style="color: var(--text-muted);">Loading backend info…</p>
      {/if}
    </div>
  </section>
</main>
