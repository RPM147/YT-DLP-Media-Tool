<script lang="ts">
  import { untrack } from "svelte";
  import { pickDirectory, pickFile, pickFiles, STUDIO_MEDIA_EXTENSIONS } from "../lib/api";
  import TimelineTrimmer from "../lib/components/TimelineTrimmer.svelte";
  import Icon from "../lib/components/Icon.svelte";
  import SpeechModelHint from "../lib/components/SpeechModelHint.svelte";
  import { t, type TranslationKey } from "../lib/i18n/index.svelte";
  import { studioStore as studio, uiStore } from "../lib/stores";
  import { speechStore } from "../lib/stores/speech.svelte";
  import { formatBytes, formatSecondsTimestamp } from "../lib/utils/format";
  import { TARGET_MB_PRESETS } from "../lib/utils/studio";

  type OutputTab = "compress" | "trim" | "audio" | "subtitle" | "merge";
  type FolderField = `${OutputTab | "split"}OutputDir`;
  const tabs = ["split", "trim", "audio", "subtitles", "compress", "merge"] as const;
  const trimModes = ["lossless", "reencode", "gif", "webp", "snapshot"] as const;
  const audioFormats = ["mp3", "opus", "flac", "m4a", "wav"] as const;
  const choice = (selected: boolean) => (selected ? "btn-primary" : "btn-secondary") + " px-3 py-2";
  const stages: Record<string, TranslationKey> = {
    trim_clip: "studio.trimming", audio_extract: "studio.extracting",
    loudnorm_pass1: "studio.measure", loudnorm_pass2: "studio.normalizing",
    subtitle_create: "studio.creatingSub", subtitle_wait: "speech.wait",
    subtitle_soft: "studio.addingSub", subtitle_hard: "studio.burningSub", concat_clips: "studio.merging",
    chapter_split: "studio.splitting", compress_pass1: "studio.pass1",
    compress_pass2: "studio.pass2", compress_hw: "studio.hardware",
  };
  let info = $derived(studio.probeInfo);
  let busy = $derived(studio.isActive);
  let plan = $derived(studio.estimate);

  $effect(() => {
    const req = uiStore.consumePendingStudioRequest();
    if (req) untrack(() => {
      void studio.loadFile(req.path, req.tab);
      if (req.startSeconds != null || req.endSeconds != null) {
        studio.applyTrimRange(req.startSeconds, req.endSeconds);
      }
    });
  });

  $effect(() => {
    if (studio.activeTab === "compress" && !studio.encodersLoaded) void studio.refreshEncoders();
    if (studio.activeTab === "subtitles") void speechStore.refresh();
  });

  async function browse() {
    const path = await pickFile(t("studio.browse"), [
      { name: t("studio.media"), extensions: [...STUDIO_MEDIA_EXTENSIONS] },
    ]);
    if (path) await studio.loadFile(path);
  }

  async function browseSubtitles() {
    const path = await pickFile(t("studio.browseSub"), [
      { name: t("studio.subFiles"), extensions: ["srt", "vtt", "ass"] },
    ]);
    if (path && !studio.isActive) studio.subtitlePath = path;
  }

  async function addClips() {
    const paths = await pickFiles(t("studio.addClips"), [
      { name: t("studio.media"), extensions: [...STUDIO_MEDIA_EXTENSIONS] },
    ]);
    await studio.addMergeClips(paths);
  }

  async function chooseFolder(field: FolderField) {
    const path = await pickDirectory(t("studio.folder"), studio[field]);
    if (path) studio[field] = path;
  }
</script>

{#snippet folder(field: FolderField)}
  <div class="flex items-end gap-2">
    <label class="min-w-0 flex-1">{t("studio.folder")}
      <input class="input-field mt-1 w-full px-3 py-2" bind:value={studio[field]}
        placeholder={t("studio.sameFolder")} disabled={busy} />
    </label>
    <button type="button" class="btn-secondary px-3 py-2" onclick={() => void chooseFolder(field)}
      disabled={busy}>{t("common.browse")}</button>
  </div>
{/snippet}

{#snippet destination(tab: OutputTab)}
  <div class="grid gap-3 sm:grid-cols-2">
    {@render folder(`${tab}OutputDir`)}
    <label>{t(tab === "compress" ? "studio.filename" : "studio.outputName")}
      <input class="input-field mt-1 w-full px-3 py-2" bind:value={studio[`${tab}OutputName`]}
        disabled={busy} placeholder={t("studio.auto")} />
    </label>
  </div>
{/snippet}

{#snippet rangeFields(snapshot: boolean)}
  <div class="grid gap-3 sm:grid-cols-2">
    <label>{t("trim.start")}
      <input type="text" class="input-field mt-1 w-full px-3 py-2" bind:value={studio.trimStartTime}
        placeholder={formatSecondsTimestamp(0)} disabled={busy} />
    </label>
    {#if !snapshot}
      <label>{t("trim.end")}
        <input type="text" class="input-field mt-1 w-full px-3 py-2" bind:value={studio.trimEndTime}
          placeholder={formatSecondsTimestamp(info?.duration_seconds ?? 0, true)} disabled={busy} />
      </label>
    {/if}
  </div>
  <p class="text-(--text-muted)">{t(snapshot ? "studio.snapshotHint" : "studio.rangeHint")}</p>
{/snippet}

<div class="mx-auto flex max-w-5xl flex-col gap-4 p-5 pb-10 text-sm">
  <header>
    <h1 class="text-xl font-bold tracking-tight">{t("studio.title")}</h1>
    <p class="mt-1 text-xs text-(--text-muted)">{t("studio.drop")}</p>
  </header>

  <section class="panel-card space-y-3 p-4">
    <div class="flex flex-wrap items-center gap-2">
      <button type="button" class="btn-primary flex items-center gap-2 px-3 py-2" disabled={busy}
        onclick={() => void browse()}><Icon name="folder-open" size={15} /> {t("studio.browse")}</button>
      <span class="min-w-32 flex-1 truncate text-xs text-(--text-muted)" title={studio.sourcePath}>
        {studio.sourcePath || t("studio.noFile")}
      </span>
      <button type="button" class="btn-secondary px-3 py-2" disabled={busy || studio.probing || !studio.sourcePath}
        onclick={() => void studio.loadFile(studio.sourcePath)}>{t("studio.reload")}</button>
    </div>
    {#if studio.probing}
      <p role="status">{t("studio.probing")}</p>
    {:else if studio.probeError}
      <p class="badge-red rounded-lg p-3" role="alert">{studio.probeError}</p>
    {:else if info}
      <div class="panel-inset flex flex-wrap items-center gap-2 p-3 text-xs">
        <strong class="mr-auto truncate text-sm">{info.file_name}</strong>
        <span>{formatBytes(info.size_bytes)}</span>
        <span class="badge-muted rounded px-2 py-1">{formatSecondsTimestamp(info.duration_seconds)}</span>
        {#if info.has_video}
          <span class="badge-accent rounded px-2 py-1">
            {#if info.width && info.height}{info.width}×{info.height}{/if}
            {info.video_codec?.toUpperCase() ?? t("studio.video")}
          </span>
        {:else}
          <span class="badge-yellow rounded px-2 py-1">{t("studio.audioOnly")}</span>
        {/if}
        {#if info.audio_codec}<span class="badge-muted rounded px-2 py-1">{info.audio_codec.toUpperCase()}</span>{/if}
        <span>{t("studio.chapters", { count: info.chapters.length })}</span>
      </div>
    {/if}
  </section>

  <div class="flex flex-wrap gap-2">
    {#each tabs as tab}
      <button type="button" aria-pressed={studio.activeTab === tab} disabled={busy}
        class={studio.activeTab === tab ? "btn-primary px-4 py-2" : "btn-secondary px-4 py-2"}
        onclick={() => studio.activeTab = tab}>
        {t(tab === "audio" ? "studio.extract" : `studio.${tab}`)}
      </button>
    {/each}
  </div>

  {#if info && studio.activeTab === "split"}
    <section class="panel-card space-y-3 p-4 text-xs">
      {#if info.chapters.length}
        <div class="flex flex-wrap items-center gap-2">
          <h2 class="mr-auto text-sm font-semibold">{t("studio.lossless")}</h2>
          <button type="button" class="btn-secondary px-3 py-1.5" disabled={busy}
            onclick={() => studio.selectAllChapters()}>{t("playlist.selectAll")}</button>
          <button type="button" class="btn-secondary px-3 py-1.5" disabled={busy}
            onclick={() => studio.clearChapterSelection()}>{t("common.clear")}</button>
        </div>
        <div class="panel-inset max-h-72 divide-y divide-(--surface-0) overflow-auto">
          {#each info.chapters as chapter, index (index)}
            <label class="flex cursor-pointer items-center gap-3 p-3 hover:bg-(--surface-0)">
              <input type="checkbox" disabled={busy} checked={studio.selectedChapterIndices.includes(index)}
                onchange={() => studio.toggleChapter(index)} />
              <span class="flex-1 truncate" title={chapter.title}>{chapter.title}</span>
              <span class="tabular-nums text-(--text-muted)">{formatSecondsTimestamp(chapter.start_time, true)} – {formatSecondsTimestamp(chapter.end_time, true)}</span>
              <span class="badge-muted rounded px-2 py-1 tabular-nums">{formatSecondsTimestamp(chapter.end_time - chapter.start_time, true)}</span>
            </label>
          {/each}
        </div>
        {@render folder("splitOutputDir")}
        <button type="button" class="btn-primary flex items-center gap-2 px-4 py-2 text-sm"
          disabled={busy || !studio.selectedChapterIndices.length} onclick={() => void studio.runChapterSplit()}>
          <Icon name="scissors" size={15} /> {t("studio.runSplit")}
        </button>
      {:else}
        <p class="panel-inset p-5 text-center text-(--text-muted)">{t("studio.empty")}</p>
      {/if}
    </section>
  {:else if info && studio.activeTab === "trim"}
    <section class="panel-card space-y-4 p-4 text-xs">
      <div class="flex flex-wrap gap-2">
        {#each trimModes as mode}
          <button type="button" class={choice(studio.trimMode === mode)} aria-pressed={studio.trimMode === mode}
            disabled={busy || (!info.has_video && mode !== "lossless")} onclick={() => studio.trimMode = mode}>
            {t(mode === "lossless" ? "studio.copy" : `studio.${mode}`)}
          </button>
        {/each}
      </div>
      <TimelineTrimmer duration={info.duration_seconds} chapters={info.chapters}
        bind:startTime={studio.trimStartTime} bind:endTime={studio.trimEndTime} disabled={busy} />
      {@render rangeFields(studio.trimMode === "snapshot")}
      {#if studio.animated}
        <div class="grid gap-3 sm:grid-cols-3">
          <label>{t("studio.fps")}
            <input type="number" min="5" max="30" required class="input-field mt-1 w-full px-3 py-2"
              bind:value={studio.trimGifFps} disabled={busy} />
          </label>
          <label>{t("studio.width")}
            <input type="number" min="160" max="1280" required class="input-field mt-1 w-full px-3 py-2"
              bind:value={studio.trimGifWidth} disabled={busy} />
          </label>
          <label>{t("studio.loops")}
            <input type="number" min="0" max="100" required class="input-field mt-1 w-full px-3 py-2"
              bind:value={studio.trimGifLoop} disabled={busy} />
          </label>
        </div>
        <p class="text-(--text-muted)">{t("studio.animationHint")}</p>
      {:else if studio.trimMode === "snapshot"}
        <label>{t("studio.snapshotFormat")}
          <select class="input-field ml-2 px-3 py-2" disabled={busy} bind:value={studio.trimSnapshotFormat}>
            <option value="png">{t("studio.png")}</option>
            <option value="jpg">{t("studio.jpg")}</option>
          </select>
        </label>
      {:else if studio.trimMode === "lossless" && info.has_video}
        <p class="text-(--text-muted)">{t("studio.keyframe")}</p>
      {/if}
      {#if !studio.validTrim && (!studio.animated || !studio.clipRange)}
        <p class="badge-yellow rounded-lg p-3" role="alert">{t("studio.badRange")}</p>
      {/if}
      {@render destination("trim")}
      <button type="button" class="btn-primary px-4 py-2 text-sm" disabled={busy || !studio.validTrim}
        onclick={() => void studio.runTrimClip()}>{t(studio.trimMode === "snapshot" ? "studio.runFrame" : "studio.runTrim")}</button>
    </section>
  {:else if info && studio.activeTab === "audio"}
    <section class="panel-card space-y-4 p-4 text-xs">
      {#if !info.has_audio}
        <p class="badge-yellow rounded-lg p-3" role="alert">{t("studio.noAudio")}</p>
      {:else}
        <div class="grid gap-3 sm:grid-cols-2">
          <label>{t("studio.audioFormat")}
            <select class="input-field mt-1 w-full px-3 py-2" bind:value={studio.audioFormat} disabled={busy}>
              {#each audioFormats as format}
                <option value={format}>{t(`studio.${format}`)}</option>
              {/each}
            </select>
          </label>
          <label>{t("studio.audio")}
            <select class="input-field mt-1 w-full px-3 py-2" bind:value={studio.audioExtractBitrateKbps}
              disabled={busy || !studio.audioHasBitrate}>
              {#each [64, 96, 128, 160, 192, 256, 320] as rate}
                <option value={rate}>{t("studio.rate", { rate })}</option>
              {/each}
            </select>
          </label>
        </div>
        <label class="flex items-center gap-2">
          <input type="checkbox" bind:checked={studio.audioNormalizeLoudness} disabled={busy} />
          {t("studio.normalize")}
        </label>
        {#if studio.audioNormalizeLoudness}
          <div class="panel-inset flex flex-wrap items-end gap-2 p-3">
            {#each [-14, -16] as value}
              <button type="button" class={choice(studio.audioTargetLufs === value)} disabled={busy}
                aria-pressed={studio.audioTargetLufs === value} onclick={() => studio.audioTargetLufs = value}>
                {t("studio.lufs", { value })}
              </button>
            {/each}
            <label>{t("studio.targetLufs")}
              <input type="number" class="input-field ml-2 w-24 px-3 py-2" min="-24" max="-9" step="any"
                required bind:value={studio.audioTargetLufs} disabled={busy} />
            </label>
          </div>
        {/if}
        <label class="flex items-center gap-2">
          <input type="checkbox" bind:checked={studio.audioUseTrimRange} disabled={busy} />
          {t("studio.useRange")}
        </label>
        {#if studio.audioUseTrimRange}
          {@render rangeFields(false)}
          {#if !studio.clipRange}<p role="alert">{t("studio.badRange")}</p>{/if}
        {/if}
        {@render destination("audio")}
        <button type="button" class="btn-primary px-4 py-2 text-sm"
          disabled={busy || !studio.validAudio}
          onclick={() => void studio.runAudioExtract()}>{t("studio.runAudio")}</button>
      {/if}
    </section>
  {:else if studio.activeTab === "subtitles"}
    <section class="panel-card space-y-4 p-4 text-xs">
      <div class="flex flex-wrap items-center gap-3">
        <button type="button" class="btn-secondary px-3 py-2" disabled={busy}
          onclick={() => void browseSubtitles()}>{t("studio.browseSub")}</button>
        <button type="button" class="btn-secondary px-3 py-2" disabled={!studio.canCreateSubtitles}
          onclick={() => void studio.runCreateSubtitles()}>{t("studio.createSub")}</button>
        <span class="min-w-0 flex-1 truncate" title={studio.subtitlePath}>{studio.subtitlePath || t("studio.noFile")}</span>
      </div>
      <p style="color: var(--text-muted);">{t("studio.createSubHelp")}</p>
      <SpeechModelHint />
      {#if !speechStore.status && speechStore.error}
        <p role="alert">{t("speech.error", { error: speechStore.error })}</p>
      {:else if speechStore.hasModel && speechStore.status?.runtime_missing.length}
        <p role="status">{t("speech.runtime", { files: speechStore.status.runtime_missing.join(", ") })}</p>
      {/if}
      {#if info && !info.has_audio}<p role="status">{t("studio.noAudio")}</p>{/if}
      <div class="flex flex-wrap gap-2">
        {#each ["soft", "hard"] as mode}
          <button type="button" class={choice(studio.subtitleMode === mode)} disabled={busy}
            aria-pressed={studio.subtitleMode === mode} onclick={() => studio.subtitleMode = mode === "soft" ? "soft" : "hard"}>
            {t(mode === "soft" ? "studio.soft" : "studio.hard")}
          </button>
        {/each}
      </div>
      <p class="panel-inset rounded-lg p-3">{t(studio.subtitleMode === "soft" ? "studio.softHint" : "studio.hardHint")}</p>
      <label>{t("studio.language")}
        <input class="input-field ml-2 w-24 px-3 py-2" bind:value={studio.subtitleLanguage}
          maxlength="3" pattern={"[a-zA-Z]{2,3}"} disabled={busy} />
      </label>
      {@render destination("subtitle")}
      {#if !info?.has_video}<p role="status">{t("studio.needVideo")}</p>{/if}
      <button type="button" class="btn-primary px-4 py-2 text-sm"
        disabled={busy || !info?.has_video || !studio.subtitlePath.trim() || !/^([a-z]{2,3})?$/i.test(studio.subtitleLanguage.trim())}
        onclick={() => void studio.runSubtitles()}>{t("studio.runSub")}</button>
    </section>
  {:else if info && studio.activeTab === "compress"}
    <section class="panel-card space-y-3 p-4 text-xs">
      {#if !info.has_video}
        <p class="badge-yellow rounded-lg p-3" role="alert">{t("studio.noVideo")}</p>
      {:else}
        <div class="flex flex-wrap items-end gap-2">
          {#each TARGET_MB_PRESETS as preset}
            <button type="button" disabled={busy} aria-pressed={studio.targetMb === preset.mb}
              class={studio.targetMb === preset.mb ? "btn-primary px-3 py-2" : "btn-secondary px-3 py-2"}
              onclick={() => studio.targetMb = preset.mb}>{t(preset.key, { mb: preset.mb })}</button>
          {/each}
          <label class="min-w-32 flex-1">{t("studio.target")}
            <input type="number" class="input-field mt-1 w-full px-3 py-2" min="0.5" max="10240" step="any"
              disabled={busy} bind:value={studio.targetMb} />
          </label>
        </div>
        <div class="grid gap-3 sm:grid-cols-3">
          <label>{t("studio.height")}
            <select class="input-field mt-1 w-full px-2 py-2" bind:value={studio.maxHeight} disabled={busy}>
              <option value={null}>{t("studio.original")}</option>
              {#each [1080, 720, 480, 360] as height}
                <option value={height}>{t("studio.resolution", { height })}</option>
              {/each}
            </select>
          </label>
          <label>{t("studio.audio")}
            <select class="input-field mt-1 w-full px-2 py-2" bind:value={studio.audioKbps} disabled={busy || !info.has_audio}>
              <option value={null}>{t("studio.auto")}</option>
              {#each [192, 128, 96, 64, 48, 32] as rate}
                <option value={rate}>{t("studio.rate", { rate })}</option>
              {/each}
            </select>
          </label>
          <label>{t("studio.encoder")}
            <select class="input-field mt-1 w-full px-2 py-2" disabled={busy} bind:value={studio.encoder}>
              {#each studio.encoders as encoder (encoder.id)}
                <option value={encoder.id}>{encoder.is_hardware ? encoder.label : t("studio.software")}</option>
              {/each}
            </select>
          </label>
        </div>
        {#if plan.ok}
          <p class="badge-accent rounded-lg p-3" role="status">{t("studio.plan", { video: plan.videoKbps, audio: plan.audioKbps })}</p>
        {:else}
          <p class="badge-red rounded-lg p-3" role="alert">{plan.reason === "too_small"
            ? t("studio.tooSmall", { min: plan.minMb.toFixed(1) }) : t("studio.invalid")}</p>
        {/if}
        {@render destination("compress")}
      {/if}
      <button type="button" class="btn-primary px-4 py-2 text-sm" disabled={busy || !info.has_video || !plan.ok}
        onclick={() => void studio.runCompress()}>{t("studio.runCompress")}</button>
    </section>
  {:else if studio.activeTab === "merge"}
    {@const status = studio.mergeCompatibility}
    {@const clips = studio.mergeClips}
    <section class="panel-card space-y-4 p-4 text-xs">
      <div class="flex flex-wrap items-center gap-2">
        <button type="button" class="btn-primary px-3 py-2" disabled={busy || clips.length >= 50}
          onclick={() => void addClips()}>{t("studio.addClips")}</button>
        {#if info}
          <button type="button" class="btn-secondary px-3 py-2" disabled={busy || clips.length >= 50}
            onclick={() => info && void studio.addMergeClips([info.path])}>{t("studio.addCurrent")}</button>
        {/if}
        {#if studio.mergeProbing}<span role="status">{t("studio.probing")}</span>{/if}
        <button type="button" class="btn-secondary ml-auto px-3 py-2" disabled={busy || (!clips.length && !studio.mergeProbing)}
          onclick={() => studio.clearMergeClips()}>{t("common.clear")}</button>
      </div>
      {#if clips.length}
        <ol class="panel-inset max-h-72 divide-y divide-(--surface-0) overflow-auto">
          {#each clips as clip, index (clip.id)}
            {@const probe = clip.probe}
            <li class="flex flex-wrap items-center gap-2 p-3">
              <span class="tabular-nums text-(--text-muted)">{index + 1}</span>
              <div class="min-w-28 flex-1 truncate" title={probe.path}>
                <strong>{probe.file_name}</strong>
                <p class="text-(--text-muted)">
                  {formatSecondsTimestamp(probe.duration_seconds, true)}
                  {#if probe.width && probe.height} · {probe.width}×{probe.height}{/if}
                  {probe.video_codec?.toUpperCase() ?? ""} {probe.audio_codec?.toUpperCase() ?? ""}
                </p>
              </div>
              <button type="button" class="btn-secondary px-2 py-1" disabled={busy || !index}
                onclick={() => studio.moveMergeClip(index, -1)}>{t("common.moveUp")}</button>
              <button type="button" class="btn-secondary px-2 py-1" disabled={busy || index === clips.length - 1}
                onclick={() => studio.moveMergeClip(index, 1)}>{t("common.moveDown")}</button>
              <button type="button" class="btn-secondary px-2 py-1" disabled={busy}
                onclick={() => studio.removeMergeClip(clip.id)}>{t("common.remove")}</button>
            </li>
          {/each}
        </ol>
      {/if}
      <div class="flex flex-wrap gap-2">
        <button type="button" class={choice(studio.mergeMode === "lossless")} disabled={busy}
          aria-pressed={studio.mergeMode === "lossless"} onclick={() => studio.mergeMode = "lossless"}>{t("studio.copy")}</button>
        <button type="button" class={choice(studio.mergeMode === "reencode")} disabled={busy}
          aria-pressed={studio.mergeMode === "reencode"} onclick={() => studio.mergeMode = "reencode"}>
          {t(clips[0]?.probe.has_video === false ? "studio.reencodeAudio" : "studio.reencode")}
        </button>
      </div>
      <div role="status" class="flex flex-wrap items-center gap-2 rounded-lg p-3"
        class:badge-green={status === "safe"} class:badge-muted={status === "tooFew"}
        class:badge-yellow={status !== "tooFew" && status !== "safe"}>
        {#if status === "safe" || status === "mixed" || status === "tooFew"}
          {t(`studio.${status}`)}
        {:else}
          <strong>{t("studio.recommend")}</strong> {t(`studio.${status}`)}
          {#if studio.mergeMode === "lossless"}
            <button type="button" class="btn-secondary ml-auto px-3 py-2" disabled={busy}
              onclick={() => studio.mergeMode = "reencode"}>{t("studio.switchEncode")}</button>
          {/if}
        {/if}
      </div>
      {@render destination("merge")}
      <button type="button" class="btn-primary px-4 py-2 text-sm" disabled={busy || studio.probing || !studio.canConcat}
        onclick={() => void studio.runConcat()}>{t("studio.runMerge")}</button>
    </section>
  {/if}

  {#if studio.hardwareFallbackSuggested}
    <div role="alert" class="badge-yellow flex flex-wrap items-center justify-between gap-2 rounded-lg p-3">
      {t("studio.fallback")}
      <button type="button" class="btn-secondary px-3 py-2" onclick={() => studio.switchToSoftwareEncoder()}>
        {t("studio.switch")}
      </button>
    </div>
  {/if}
  {#if studio.errorMessage}
    <p class="badge-red rounded-lg p-3" role="alert">{studio.errorMessage}</p>
  {:else if studio.status === "cancelled"}
    <p role="status" class="badge-muted rounded-lg p-3">{t("studio.cancelled")}</p>
  {:else if busy}
    <section class="panel-card space-y-3 p-4">
      <div class="flex flex-wrap items-center gap-3">
        <span class="badge-accent rounded-md px-2 py-1">{t(stages[studio.stage] ?? "studio.started")}</span>
        <strong>{Math.round(studio.percent)}%</strong>
        <span>{studio.speedText}</span>
        {#if studio.currentIndex}
          <span>{studio.currentIndex} / {studio.totalCount} · {studio.currentLabel}</span>
        {/if}
        <button type="button" class="btn-danger ml-auto px-3 py-2" disabled={studio.cancelling}
          onclick={() => void studio.cancelActiveJob()}>{t("common.cancel")}</button>
      </div>
      <progress class="h-2 w-full accent-(--accent)" max="100" value={studio.percent} aria-label={t("studio.progress")}></progress>
    </section>
  {:else if studio.lastResult}
    {@const result = studio.lastResult}
    {@const delta = result.input_size_bytes && result.kind !== "subtitle_create" ? (result.total_output_bytes / result.input_size_bytes - 1) * 100 : null}
    <section class="panel-card space-y-3 p-4">
      <div class="flex flex-wrap items-center gap-3">
        <strong>{t("studio.completed")}</strong>
        {#if delta !== null}
          <span>{formatBytes(result.input_size_bytes)} → {formatBytes(result.total_output_bytes)}</span>
          <span class="badge-green rounded-md px-2 py-1">{delta > 0 ? "+" : ""}{delta.toFixed(1)}%</span>
        {/if}
        <button class="btn-secondary ml-auto px-3 py-2 text-xs" type="button"
          onclick={() => void uiStore.openPath(result.output_dir)}>{t("studio.openFolder")}</button>
      </div>
      <div class="panel-inset max-h-72 divide-y divide-(--surface-0) overflow-y-auto">
        {#each result.outputs as file (file.path)}
          <div class="flex flex-wrap items-center gap-2 p-3 text-xs">
            <span class="min-w-24 flex-1 truncate" title={file.path}>{file.file_name}</span>
            <span>{formatBytes(file.size_bytes)}</span>
            <button class="btn-secondary px-2 py-1" type="button" onclick={() => void uiStore.openPath(file.path)}>{t("common.openFile")}</button>
            <button class="btn-secondary px-2 py-1" type="button" onclick={() => void uiStore.revealPath(file.path)}>{t("common.revealInFolder")}</button>
          </div>
        {/each}
      </div>
    </section>
  {/if}
</div>
