<script lang="ts">
  import {
    isCookieDbLockedError,
    launchFfplay,
    parseAppError,
    resolvePlayerPreview,
    type PlayerPreviewResolution,
  } from "../lib/api";
  import Icon from "../lib/components/Icon.svelte";
  import { t, type TranslationKey } from "../lib/i18n/index.svelte";
  import {
    downloadsStore,
    logsStore,
    queueStore,
    toastStore,
    uiStore,
  } from "../lib/stores";
  import { formatDuration, formatSecondsTimestamp } from "../lib/utils/format";

  let url = $state<string>("");
  let seek = $state<{ url: string; seconds: number | null } | null>(null);
  let resolvedForUrl = $state<string>("");
  let resolving = $state<boolean>(false);
  let launchingFfplay = $state<boolean>(false);
  let resolution = $state<PlayerPreviewResolution | null>(null);
  let errorMsg = $state<string | null>(null);
  let html5PlaybackFailed = $state<boolean>(false);

  let ffplayBlocked = $derived(resolution?.warning_code === "PROXY_PREVIEW_DISABLED" && !resolution.recommend_ffplay);
  let mediaEl = $state<HTMLMediaElement>();
  let resolvingUrl = "";
  let request = 0;

  function seekMedia() {
    if (!mediaEl || seek?.seconds == null || !Number.isFinite(seek.seconds)
      || (seek.url !== resolvedForUrl && seek.url !== resolution?.webpage_url)) return;
    const duration = mediaEl.duration;
    mediaEl.currentTime = Math.max(0, Math.min(seek.seconds, Number.isFinite(duration) ? duration : Infinity));
  }

  function resolutionMatchesInput(): boolean {
    if (!resolution) return false;
    const trimmed = url.trim();
    return (
      !trimmed ||
      trimmed === resolvedForUrl ||
      trimmed === resolution.webpage_url
    );
  }

  $effect(() => {
    const incoming = uiStore.consumePendingPlayerUrl();
    if (incoming) {
      url = incoming.url;
      seek = { url: incoming.url.trim(), seconds: incoming.startSeconds };
      if (resolutionMatchesInput()) {
        request++;
        resolving = false;
        resolvingUrl = "";
        seekMedia();
      } else if (incoming.autoResolve && resolvingUrl !== url.trim()) {
        void resolveUrl(incoming.url);
      }
    }
  });

  function localizedWarning(res: PlayerPreviewResolution): string | null {
    if (!res.warning_code && !res.warning_message) return null;
    if (res.warning_code) {
      const key = `player.warning.${res.warning_code}` as TranslationKey;
      const translated = t(key);
      if (translated !== key) return translated;
    }
    return res.warning_message ?? null;
  }

  async function resolveUrl(targetOverride?: string) {
    const target = (targetOverride ?? url).trim();
    if (!target) return;
    url = target;
    const revision = ++request;
    resolvingUrl = target;
    resolving = true;
    errorMsg = null;
    html5PlaybackFailed = false;
    logsStore.append("player", "info", `Resolving stream preview: ${target}`);

    try {
      const res = await resolvePlayerPreview(target, uiStore.cookieSource);
      if (revision !== request) return;
      resolution = res;
      resolvedForUrl = target;
      logsStore.append(
        "player",
        res.html5_compatible ? "success" : "warn",
        `Preview resolved (${res.title}) — HTML5: ${res.html5_compatible}, ffplay recommended: ${res.recommend_ffplay}`
      );
    } catch (err) {
      if (revision !== request) return;
      const parsed = parseAppError(err);
      errorMsg = parsed.message;
      if (isCookieDbLockedError(err)) {
        const browser =
          typeof parsed.details?.browser === "string"
            ? parsed.details.browser
            : uiStore.cookieSource.kind === "browser"
              ? uiStore.cookieSource.browser
              : "browser";
        uiStore.openCookieLocked({
          browser,
          detail:
            typeof parsed.details?.detail === "string"
              ? parsed.details.detail
              : parsed.message,
          onRetry: async () => {
            await resolveUrl(target);
          },
        });
      } else {
        toastStore.error(parsed.message);
      }
      logsStore.append("player", "error", `Preview resolve failed: ${parsed.message}`);
    } finally {
      if (revision === request) {
        resolving = false;
        resolvingUrl = "";
      }
    }
  }

  async function openExternalFfplay(forceResolved = false) {
    const useResolved = forceResolved || resolutionMatchesInput();
    const directStream = useResolved ? (resolution?.ffplay_stream_url ?? null) : null;
    const pairedAudio = useResolved ? (resolution?.ffplay_audio_url ?? null) : null;
    const target = directStream || url.trim();
    if (!target) return;

    const seekMatches = directStream
      ? seek?.url === resolvedForUrl || seek?.url === resolution?.webpage_url
      : seek?.url === target;
    launchingFfplay = true;
    try {
      const launched = await launchFfplay({
        target,
        windowTitle: useResolved ? (resolution?.title ?? null) : null,
        cookieSource: uiStore.cookieSource,
        isDirectStream: Boolean(directStream),
        audioUrl: pairedAudio,
        startSeconds: seekMatches ? seek?.seconds : null,
      });
      toastStore.success(
        t("player.ffplayLaunchedToast", { title: launched.window_title })
      );
      logsStore.append(
        "player",
        "info",
        `Launched ffplay (pid: ${launched.pid ?? "?"}): ${launched.window_title}`
      );
    } catch (err) {
      const parsed = parseAppError(err);
      if (isCookieDbLockedError(err)) {
        const browser =
          typeof parsed.details?.browser === "string"
            ? parsed.details.browser
            : uiStore.cookieSource.kind === "browser"
              ? uiStore.cookieSource.browser
              : "browser";
        uiStore.openCookieLocked({
          browser,
          detail:
            typeof parsed.details?.detail === "string"
              ? parsed.details.detail
              : parsed.message,
          onRetry: async () => {
            await openExternalFfplay(forceResolved);
          },
        });
      } else {
        toastStore.error(parsed.message);
      }
      logsStore.append("player", "error", `ffplay launch failed: ${parsed.message}`);
    } finally {
      launchingFfplay = false;
    }
  }

  async function enqueueCurrent(forceResolved = false) {
    const useResolved = forceResolved || resolutionMatchesInput();
    const target = (useResolved ? resolution?.webpage_url : null) || url.trim();
    if (!target) return;
    const opts = downloadsStore.buildCurrentOptions(target);
    await queueStore.addItem({
      url: target,
      title: useResolved ? (resolution?.title ?? null) : null,
      options: opts,
    });
  }
</script>

<div class="mx-auto flex max-w-5xl flex-col gap-4 p-5 pb-10">
  <header>
    <h1 class="text-xl font-bold tracking-tight" style="color: var(--text-primary);">
      {t("player.title")}
    </h1>
    <p class="mt-0.5 text-xs" style="color: var(--text-muted);">
      {t("player.subtitle")}
    </p>
  </header>

  <!-- URL Bar -->
  <section class="panel-card p-4">
    <form
      class="flex flex-wrap gap-2"
      onsubmit={(e) => {
        e.preventDefault();
        void resolveUrl();
      }}
    >
      <input
        type="url"
        class="input-field min-w-60 flex-1 px-3.5 py-2.5 text-sm"
        placeholder={t("player.urlPlaceholder")}
        bind:value={url}
        oninput={e => { if (e.currentTarget.value.trim() !== seek?.url) seek = null; }}
      />

      <button
        type="submit"
        disabled={resolving || !url.trim()}
        class="btn-primary flex items-center gap-1.5 px-4 py-2 text-xs"
      >
        <Icon name={resolving ? "refresh" : "play"} size={14} class={resolving ? "animate-spin-smooth" : ""} />
        <span>{resolving ? t("player.resolving") : t("player.resolve")}</span>
      </button>

      <button
        type="button"
        disabled={launchingFfplay || (ffplayBlocked && resolutionMatchesInput()) || (!url.trim() && !resolution?.ffplay_stream_url)}
        onclick={() => void openExternalFfplay()}
        class="btn-secondary flex items-center gap-1.5 px-3.5 py-2 text-xs"
      >
        <Icon name="external" size={14} />
        <span>{launchingFfplay ? t("player.launchingFfplay") : t("player.openFfplay")}</span>
      </button>

      <button
        type="button"
        disabled={!url.trim() && !resolution?.webpage_url}
        onclick={() => void enqueueCurrent()}
        class="btn-secondary flex items-center gap-1.5 px-3.5 py-2 text-xs"
      >
        <Icon name="plus" size={14} />
        <span>{t("player.addToQueue")}</span>
      </button>
    </form>
    {#if seek?.seconds != null && seek.seconds > 0 && seek.url === url.trim()}
      <span class="badge-accent mt-2 inline-flex items-center gap-2 rounded-full px-3 py-1 text-xs">
        {t("clip.starts", { time: formatSecondsTimestamp(seek.seconds) })}
        <button aria-label={t("common.clear")} onclick={() => {
          if (seek) seek.seconds = 0;
          seekMedia();
          seek = null;
        }}><Icon name="x" size={12} /></button>
      </span>
    {/if}

    {#if errorMsg}
      <div
        class="mt-3 rounded-xl border px-3.5 py-2.5 text-xs"
        style="background-color: rgba(var(--red-rgb), 0.1); border-color: rgba(var(--red-rgb), 0.3); color: var(--red);"
      >
        {errorMsg}
      </div>
    {/if}
  </section>

  <!-- Player Stage -->
  {#if resolution}
    {@const warnText = localizedWarning(resolution)}
    <section class="panel-card space-y-4 p-4">
      <!-- Warning Banner (Auth/Cookie, HLS, Split DASH, Incompatible Codec, Playlist) -->
      {#if warnText || html5PlaybackFailed}
        <div
          class="flex flex-wrap items-center justify-between gap-3 rounded-xl border px-4 py-3 text-xs"
          style="background-color: rgba(var(--yellow-rgb), 0.1); border-color: rgba(var(--yellow-rgb), 0.35);"
          role="alert"
        >
          <div class="flex min-w-0 items-start gap-2.5">
            <span class="mt-0.5 shrink-0" style="color: var(--yellow);">
              <Icon name="alert" size={16} />
            </span>
            <p class="leading-relaxed" style="color: var(--text-primary);">
              {html5PlaybackFailed ? t("player.html5PlaybackError") : warnText}
            </p>
          </div>
          {#if !ffplayBlocked && (resolution.ffplay_stream_url || resolution.recommend_ffplay || html5PlaybackFailed)}
            <button
              type="button"
              disabled={launchingFfplay}
              onclick={() => void openExternalFfplay(true)}
              class="btn-primary flex shrink-0 items-center gap-1.5 px-3.5 py-1.5 text-xs"
            >
              <Icon name="external" size={13} />
              <span>{t("player.openFfplay")}</span>
            </button>
          {/if}
        </div>
      {/if}

      <!-- Embedded HTML5 Video / Audio Preview -->
      {#if resolution.html5_compatible && resolution.preview_stream && !html5PlaybackFailed}
        {@const stream = resolution.preview_stream}
        <div class="overflow-hidden rounded-xl border bg-black" style="border-color: var(--surface-0);">
          {#if stream.kind === "audio_only"}
            <div class="flex flex-col items-center gap-4 p-8" style="background-color: var(--bg-crust);">
              {#if resolution.thumbnail}
                <img
                  src={resolution.thumbnail}
                  alt={resolution.title}
                  class="h-40 w-40 rounded-2xl object-cover shadow-lg"
                />
              {/if}
              <!-- svelte-ignore a11y_media_has_caption -->
              <audio
                bind:this={mediaEl}
                onloadedmetadata={seekMedia}
                controls
                src={stream.url}
                class="w-full max-w-xl"
                onerror={() => {
                  html5PlaybackFailed = true;
                }}
              ></audio>
            </div>
          {:else}
            <!-- svelte-ignore a11y_media_has_caption -->
            <video
              bind:this={mediaEl}
              onloadedmetadata={seekMedia}
              controls
              playsinline
              poster={resolution.thumbnail ?? undefined}
              src={stream.url}
              class="aspect-video max-h-[60vh] w-full bg-black"
              onerror={() => {
                html5PlaybackFailed = true;
              }}
            ></video>
          {/if}
        </div>
      {:else}
        <div class="panel-inset flex flex-col items-center justify-center gap-3 px-6 py-12 text-center">
          {#if resolution.thumbnail}
            <img
              src={resolution.thumbnail}
              alt={resolution.title}
              class="h-36 rounded-xl object-cover shadow-md"
            />
          {/if}
          <h3 class="text-sm font-semibold" style="color: var(--text-primary);">
            {t("player.html5UnavailableTitle")}
          </h3>
          {#if !ffplayBlocked && resolution.ffplay_stream_url}
            <button
              type="button"
              disabled={launchingFfplay}
              onclick={() => void openExternalFfplay(true)}
              class="btn-primary flex items-center gap-1.5 px-4 py-2 text-xs"
            >
              <Icon name="external" size={14} />
              <span>{t("player.openFfplay")}</span>
            </button>
          {/if}
        </div>
      {/if}

      <!-- Metadata & Stream Details -->
      <div class="flex flex-wrap items-center justify-between gap-3 border-t pt-3" style="border-color: var(--surface-0);">
        <div class="min-w-0 flex-1">
          <h2 class="truncate text-base font-bold" style="color: var(--text-primary);">
            {resolution.title}
          </h2>
          <div class="mt-1 flex flex-wrap items-center gap-2 text-xs">
            {#if resolution.duration != null}
              <span class="badge-muted tabular-nums rounded-full px-2 py-0.5 text-[11px]">
                {formatDuration(resolution.duration)}
              </span>
            {/if}
            {#if resolution.preview_stream}
              <span class="badge-accent rounded-full px-2 py-0.5 text-[11px] font-semibold">
                {t(`player.streamKind.${resolution.preview_stream.kind}` as TranslationKey)}
              </span>
              {#if resolution.preview_stream.height}
                <span class="badge-muted rounded-full px-2 py-0.5 text-[11px]">
                  {resolution.preview_stream.height}p
                </span>
              {/if}
              {#if resolution.preview_stream.ext}
                <span class="badge-muted rounded-full px-2 py-0.5 text-[11px] uppercase">
                  {resolution.preview_stream.ext}
                </span>
              {/if}
              {#if resolution.preview_stream.vcodec && resolution.preview_stream.vcodec !== "none"}
                <span class="badge-muted rounded-full px-2 py-0.5 font-mono text-[10px]">
                  {resolution.preview_stream.vcodec}
                </span>
              {/if}
            {/if}
          </div>
        </div>

        <div class="flex items-center gap-2">
          <button
            type="button"
            onclick={() => void uiStore.openUrl(resolution!.webpage_url)}
            class="btn-secondary flex items-center gap-1.5 px-3 py-1.5 text-xs"
          >
            <Icon name="external" size={13} />
            <span>{t("common.openInBrowser")}</span>
          </button>
          <button
            type="button"
            onclick={() => void enqueueCurrent(true)}
            class="btn-primary flex items-center gap-1.5 px-3.5 py-1.5 text-xs"
          >
            <Icon name="plus" size={13} />
            <span>{t("player.addToQueue")}</span>
          </button>
        </div>
      </div>
    </section>
  {:else}
    <div class="panel-card flex flex-col items-center justify-center px-6 py-16 text-center">
      <div
        class="mb-3 flex h-12 w-12 items-center justify-center rounded-2xl"
        style="background-color: var(--surface-0); color: var(--text-muted);"
      >
        <Icon name="play" size={22} />
      </div>
      <h3 class="text-sm font-semibold" style="color: var(--text-primary);">
        {t("player.emptyTitle")}
      </h3>
      <p class="mt-1 max-w-md text-xs" style="color: var(--text-muted);">
        {t("player.emptyDesc")}
      </p>
    </div>
  {/if}
</div>
