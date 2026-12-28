import {
  cancelStudioJob, isTauriRuntime, listStudioEncoders, parseAppError, probeMediaFile,
  runStudioChapterSplit, runStudioCompress, runStudioTrimClip, runStudioAudioExtract,
  runStudioCreateSubtitles, runStudioSubtitles, runStudioConcat,
  type TrimClipMode, type AudioExtractFormat, type SubtitleApplyMode, type ConcatMode,
  type HardwareEncoderInfo, type MediaProbeInfo, type StudioEvent, type StudioJobResult,
} from "../api";
import { t } from "../i18n/index.svelte";
import { formatSecondsTimestamp, parseTimestampToSeconds } from "../utils/format";
import { computeTargetBitratesEstimate } from "../utils/studio";
import { logsStore } from "./logs.svelte";
import { speechStore } from "./speech.svelte";
import { toastStore } from "./toast.svelte";

export type StudioSubTab = "split" | "trim" | "audio" | "subtitles" | "compress" | "merge";

function output(dir: string, name: string) {
  return { output_dir: dir.trim() || undefined, output_name: name.trim() || undefined };
}

function timestamp(value: string | null, fallback: number) {
  return value?.trim() ? parseTimestampToSeconds(value) : fallback;
}

const software: HardwareEncoderInfo = {
  id: "software", codec: "libx264", label: "Software (x264)", is_hardware: false, two_pass: true,
};

class StudioStore {
  activeTab = $state<StudioSubTab>("split");
  sourcePath = $state("");
  probeInfo = $state<MediaProbeInfo | null>(null);
  probing = $state(false);
  probeError = $state<string | null>(null);
  encoders = $state<HardwareEncoderInfo[]>([software]);
  encodersLoaded = $state(false);
  selectedChapterIndices = $state<number[]>([]);
  trimMode = $state<TrimClipMode>("lossless");
  trimStartTime = $state<string | null>(null);
  trimEndTime = $state<string | null>(null);
  trimGifFps = $state(12);
  trimGifWidth = $state(480);
  trimGifLoop = $state(0);
  trimSnapshotFormat = $state<"png" | "jpg">("png");
  trimOutputDir = $state("");
  trimOutputName = $state("");
  audioFormat = $state<AudioExtractFormat>("mp3");
  audioExtractBitrateKbps = $state(192);
  audioNormalizeLoudness = $state(false);
  audioTargetLufs = $state(-14);
  audioUseTrimRange = $state(false);
  audioOutputDir = $state("");
  audioOutputName = $state("");
  subtitlePath = $state("");
  subtitleMode = $state<SubtitleApplyMode>("soft");
  subtitleLanguage = $state("");
  subtitleOutputDir = $state("");
  subtitleOutputName = $state("");
  mergeClips = $state<Array<{ id: string; probe: MediaProbeInfo }>>([]);
  mergeProbing = $state(false);
  mergeMode = $state<ConcatMode>("lossless");
  mergeOutputDir = $state("");
  mergeOutputName = $state("");
  private mergeRevision = 0;
  private pendingClips: string[] = [];
  splitOutputDir = $state("");
  compressOutputDir = $state("");
  compressOutputName = $state("");
  targetMb = $state(10);
  maxHeight = $state<null | 1080 | 720 | 480 | 360>(null);
  audioKbps = $state<number | null>(null);
  encoder = $state("software");
  status = $state<"idle" | "running" | "completed" | "cancelled" | "error">("idle");
  activeJobId = $state<string | null>(null);
  cancelling = $state(false);
  percent = $state(0);
  stage = $state("");
  speedText = $state("");
  currentIndex = $state(0);
  totalCount = $state(0);
  currentLabel = $state("");
  errorMessage = $state<string | null>(null);
  hardwareFallbackSuggested = $state(false);
  lastResult = $state<StudioJobResult | null>(null);
  private probeRevision = 0;
  private encoderRevision = 0;
  private failedJobId: string | null = null;
  private jobSourcePath = "";

  get isActive() {
    return this.status === "running";
  }

  get estimate() {
    const info = this.probeInfo;
    return computeTargetBitratesEstimate(info?.duration_seconds ?? 0, this.targetMb,
      info?.has_audio ?? false, this.audioKbps);
  }

  async loadFile(path: string, preferredTab?: StudioSubTab) {
    if (this.isActive) {
      toastStore.warning(t("studio.busy"));
      return;
    }
    const revision = ++this.probeRevision;
    this.clearJob();
    if (preferredTab) this.activeTab = preferredTab;
    if (path !== this.sourcePath) {
      this.trimOutputName = this.audioOutputName = this.subtitleOutputName = this.compressOutputName = "";
      this.applyTrimRange();
      this.audioUseTrimRange = false;
      if (this.sourcePath) this.subtitlePath = "";
      this.trimMode = "lossless";
    }
    this.sourcePath = path;
    this.probeInfo = null;
    this.selectedChapterIndices = [];
    this.probeError = null;
    this.probing = true;
    try {
      const info = await probeMediaFile(path);
      if (revision !== this.probeRevision) return;
      this.probeInfo = info;
      this.selectAllChapters();
    } catch (err) {
      if (revision !== this.probeRevision) return;
      this.probeError = t("studio.probeError", { error: parseAppError(err).message });
      logsStore.append("app", "error", this.probeError);
      toastStore.error(this.probeError);
    } finally {
      if (revision === this.probeRevision) this.probing = false;
    }
  }

  async refreshEncoders() {
    if (!isTauriRuntime()) {
      this.encodersLoaded = true;
      return;
    }
    const revision = ++this.encoderRevision;
    try {
      const list = await listStudioEncoders();
      if (revision !== this.encoderRevision) return;
      this.encoders = list.some((item) => item.id === "software") ? list : [software, ...list];
      if (!this.encoders.some((item) => item.id === this.encoder)) this.switchToSoftwareEncoder();
      this.encodersLoaded = true;
    } catch (err) {
      if (revision !== this.encoderRevision) return;
      const message = t("studio.encoderError", { error: parseAppError(err).message });
      logsStore.append("app", "warn", message);
      toastStore.warning(message);
    }
  }

  toggleChapter(index: number) {
    if (this.isActive || !this.probeInfo?.chapters[index]) return;
    const selected = this.selectedChapterIndices;
    this.selectedChapterIndices = selected.includes(index)
      ? selected.filter((i) => i !== index) : [...selected, index].sort((a, b) => a - b);
  }

  selectAllChapters() {
    if (!this.isActive) this.selectedChapterIndices = this.probeInfo?.chapters.map((_, i) => i) ?? [];
  }

  clearChapterSelection() {
    if (!this.isActive) this.selectedChapterIndices = [];
  }

  applyTrimRange(startSeconds?: number, endSeconds?: number) {
    if (this.isActive) return;
    const format = (s?: number) => s != null && Number.isFinite(s) && s >= 0
      ? formatSecondsTimestamp(s, true) : null;
    this.trimStartTime = format(startSeconds);
    this.trimEndTime = format(endSeconds);
  }

  get clipRange() {
    const duration = this.probeInfo?.duration_seconds ?? 0;
    const start = timestamp(this.trimStartTime, 0);
    const end = timestamp(this.trimEndTime, duration);
    if (start == null || end == null || Math.min(duration, end) < start + 0.05) return null;
    return { start_seconds: start, end_seconds: Math.min(duration, end) };
  }

  get animated() {
    return this.trimMode === "gif" || this.trimMode === "webp";
  }

  get validTrim() {
    const info = this.probeInfo;
    if (!info || (!info.has_video && this.trimMode !== "lossless")) return false;
    if (this.trimMode === "snapshot") {
      const start = timestamp(this.trimStartTime, 0);
      return start != null && start <= info.duration_seconds;
    }
    const range = this.clipRange;
    return !!range && (!this.animated || (range.end_seconds - range.start_seconds <= 120 &&
      Number.isInteger(this.trimGifFps) && this.trimGifFps >= 5 && this.trimGifFps <= 30 &&
      Number.isInteger(this.trimGifWidth) && this.trimGifWidth >= 160 && this.trimGifWidth <= 1280 &&
      Number.isInteger(this.trimGifLoop) && this.trimGifLoop >= 0 && this.trimGifLoop <= 100));
  }

  get validAudio() {
    return (!this.audioUseTrimRange || !!this.clipRange) &&
      (!this.audioNormalizeLoudness || (this.audioTargetLufs >= -24 && this.audioTargetLufs <= -9));
  }

  async runTrimClip() {
    const info = this.probeInfo;
    if (!info || !this.validTrim) return;
    const snapshot = this.trimMode === "snapshot";
    await this.run((job_id, send) => runStudioTrimClip({
      job_id, input_path: info.path, mode: this.trimMode, ...output(this.trimOutputDir, this.trimOutputName),
      start_seconds: timestamp(this.trimStartTime, 0) ?? 0,
      end_seconds: snapshot ? undefined : this.clipRange?.end_seconds,
      snapshot_format: snapshot ? this.trimSnapshotFormat : undefined,
      ...(this.animated ? { gif_fps: this.trimGifFps, gif_width: this.trimGifWidth, gif_loop: this.trimGifLoop } : {}),
    }, send));
  }

  get audioHasBitrate() {
    return this.audioFormat !== "flac" && this.audioFormat !== "wav";
  }

  async runAudioExtract() {
    const info = this.probeInfo;
    if (!info?.has_audio || !this.validAudio) return;
    await this.run((job_id, send) => runStudioAudioExtract({
      job_id, input_path: info.path, format: this.audioFormat, ...output(this.audioOutputDir, this.audioOutputName),
      bitrate_kbps: this.audioHasBitrate ? this.audioExtractBitrateKbps : undefined,
      normalize_loudness: this.audioNormalizeLoudness,
      target_lufs: this.audioNormalizeLoudness ? this.audioTargetLufs : undefined,
      ...(this.audioUseTrimRange ? this.clipRange : {}),
    }, send));
  }

  get canCreateSubtitles() {
    return !this.isActive && !this.probing && !!this.probeInfo?.has_audio &&
      speechStore.hasModel && !speechStore.status?.runtime_missing.length;
  }

  async runCreateSubtitles() {
    const info = this.probeInfo;
    if (!info || !this.canCreateSubtitles) return;
    await this.run((job_id, send) => runStudioCreateSubtitles({ job_id, input_path: info.path }, send));
  }

  async runSubtitles() {
    const info = this.probeInfo;
    const subtitle_path = this.subtitlePath.trim();
    const language = this.subtitleLanguage.trim() || undefined;
    if (!info?.has_video || !subtitle_path || (language && !/^[a-z]{2,3}$/i.test(language))) return;
    await this.run((job_id, send) => runStudioSubtitles({
      job_id, input_path: info.path, subtitle_path, mode: this.subtitleMode, language,
      ...output(this.subtitleOutputDir, this.subtitleOutputName),
    }, send));
  }

  async addMergeClips(paths: string[]) {
    if (this.isActive) return;
    this.pendingClips.push(...paths.map(p => p.trim()).filter(Boolean));
    if (this.mergeProbing) return;
    const revision = ++this.mergeRevision;
    this.mergeProbing = true;
    try {
      // Probe serially in selection order, including drops during an earlier batch.
      while (this.pendingClips.length) {
        if (this.mergeClips.length >= 50) {
          this.pendingClips = [];
          toastStore.warning(t("studio.clipLimit"));
          break;
        }
        const path = this.pendingClips.shift();
        if (!path) break;
        try {
          const probe = await probeMediaFile(path);
          if (revision !== this.mergeRevision) return;
          this.mergeClips.push({ id: crypto.randomUUID(), probe });
        } catch (err) {
          if (revision !== this.mergeRevision) return;
          toastStore.error(t("studio.probeError", { error: parseAppError(err).message }));
        }
      }
    } finally {
      if (revision === this.mergeRevision) this.mergeProbing = false;
    }
  }

  removeMergeClip(id: string) {
    if (!this.isActive) this.mergeClips = this.mergeClips.filter(clip => clip.id !== id);
  }

  moveMergeClip(index: number, delta: -1 | 1) {
    const to = index + delta;
    const clips = this.mergeClips;
    if (this.isActive || !clips[index] || !clips[to]) return;
    [clips[index], clips[to]] = [clips[to], clips[index]];
  }

  clearMergeClips() {
    if (this.isActive) return;
    ++this.mergeRevision;
    this.pendingClips = [];
    this.mergeProbing = false;
    this.mergeClips = [];
  }

  mergeCompatibility = $derived.by((): "tooFew" | "mixed" | "videoCodec" | "dimensions" | "audioMismatch" |
      "videoParams" | "audioParams" | "safe" => {
    const clips = this.mergeClips;
    if (clips.length < 2) return "tooFew";
    const first = clips[0].probe;
    if (clips.some(({ probe }) => probe.has_video !== first.has_video)) return "mixed";
    if (first.has_video) {
      if (!first.video_codec || clips.some(({ probe }) => probe.video_codec !== first.video_codec)) return "videoCodec";
      if (!first.width || !first.height ||
          clips.some(({ probe }) => probe.width !== first.width || probe.height !== first.height)) return "dimensions";
    }
    if (clips.some(({ probe }) => probe.has_audio !== first.has_audio ||
        (first.has_audio && (!first.audio_codec || probe.audio_codec !== first.audio_codec)))) return "audioMismatch";
    if (first.has_video && clips.some(({ probe }) => probe.rotation !== first.rotation ||
        probe.video_time_base !== first.video_time_base || probe.pixel_format !== first.pixel_format)) return "videoParams";
    if (first.has_audio && clips.some(({ probe }) => probe.audio_time_base !== first.audio_time_base ||
        probe.audio_sample_rate !== first.audio_sample_rate || probe.audio_channels !== first.audio_channels)) return "audioParams";
    return "safe";
  });

  get canConcat() {
    const status = this.mergeCompatibility;
    return !this.mergeProbing && status !== "tooFew" && status !== "mixed" &&
      (status === "safe" || this.mergeMode === "reencode");
  }

  async runConcat() {
    if (!this.canConcat) return;
    await this.run((job_id, send) => runStudioConcat({
      job_id, input_paths: this.mergeClips.map(c => c.probe.path), mode: this.mergeMode,
      ...output(this.mergeOutputDir, this.mergeOutputName),
    }, send));
  }

  async runChapterSplit() {
    const info = this.probeInfo;
    if (!info || !this.selectedChapterIndices.length) return;
    await this.run((job_id, send) => runStudioChapterSplit({
      input_path: info.path, job_id, output_dir: this.splitOutputDir.trim() || undefined,
      chapter_indices: [...this.selectedChapterIndices],
    }, send));
  }

  async runCompress() {
    const info = this.probeInfo;
    if (!info?.has_video || !this.estimate.ok) return;
    await this.run((job_id, send) => runStudioCompress({
      input_path: info.path, job_id, output_dir: this.compressOutputDir.trim() || undefined,
      output_name: this.compressOutputName.trim() || undefined, target_mb: this.targetMb,
      encoder: this.encoder, max_height: this.maxHeight ?? undefined,
      audio_kbps: info.has_audio ? this.audioKbps ?? undefined : undefined,
    }, send));
  }

  private async run(start: (id: string, send: (event: StudioEvent) => void) => Promise<StudioJobResult>) {
    if (this.isActive || this.probing) return;
    this.clearJob();
    const job_id = crypto.randomUUID();
    this.activeJobId = job_id;
    this.jobSourcePath = this.sourcePath;
    this.status = "running";
    try {
      const result = await start(job_id, (event) => this.handleEvent(event));
      this.handleEvent({ event: "completed", job_id, result });
    } catch (err) {
      const { code, message } = parseAppError(err);
      this.handleEvent(code === "CANCELLED" ? { event: "cancelled", job_id }
        : { event: "error", job_id, code, message, hardware_fallback_suggested: false });
    }
  }

  async cancelActiveJob() {
    const id = this.activeJobId;
    if (!id || this.cancelling) return;
    this.cancelling = true;
    try {
      const accepted = await cancelStudioJob(id);
      if (!accepted && id === this.activeJobId) this.cancelling = false;
    } catch (err) {
      if (id !== this.activeJobId) return;
      this.cancelling = false;
      const message = t("studio.cancelError", { error: parseAppError(err).message });
      toastStore.error(message);
      logsStore.append("app", "error", message);
    }
  }

  switchToSoftwareEncoder() {
    this.encoder = "software";
    this.hardwareFallbackSuggested = false;
  }

  handleEvent(event: StudioEvent) {
    // The command promise and channel can finish in either order. Notify only once.
    if (event.job_id !== this.activeJobId) {
      if (event.event === "error" && event.job_id === this.failedJobId && event.hardware_fallback_suggested) {
        this.hardwareFallbackSuggested = true;
      }
      return;
    }
    switch (event.event) {
      case "started":
        this.totalCount = event.total_count;
        logsStore.append("app", "info", t("studio.started"));
        return;
      case "progress":
        this.percent = Math.min(100, Math.max(0, event.percent));
        this.stage = event.stage;
        this.speedText = event.speed_text ?? "";
        this.currentIndex = event.current_index ?? 0;
        this.totalCount = event.total_count ?? this.totalCount;
        this.currentLabel = event.current_label ?? "";
        return;
      case "completed":
        this.lastResult = event.result;
        if (event.result.kind === "subtitle_create" && event.result.outputs[0] &&
            this.sourcePath === this.jobSourcePath && this.probeInfo?.path === event.result.input_path) {
          this.subtitlePath = event.result.outputs[0].path;
          const language = event.result.detected_language;
          if (!this.subtitleLanguage.trim() && language && /^[a-z]{2,3}$/i.test(language)) {
            this.subtitleLanguage = language;
          }
        }
        this.percent = 100;
        toastStore.success(t("studio.completed"));
        logsStore.append("app", "success", t("studio.completed"));
        break;
      case "cancelled":
        toastStore.info(t("studio.cancelled"));
        logsStore.append("app", "info", t("studio.cancelled"));
        break;
      case "error":
        this.failedJobId = event.job_id;
        this.errorMessage = t("studio.failed", {
          error: event.message.endsWith("No speech was detected") ? t("speech.none") : event.message,
        });
        this.hardwareFallbackSuggested = event.hardware_fallback_suggested;
        toastStore.error(this.errorMessage);
        logsStore.append("app", "error", this.errorMessage);
        break;
    }
    this.status = event.event;
    this.activeJobId = null;
    this.cancelling = false;
  }

  private clearJob() {
    this.status = "idle";
    this.activeJobId = this.failedJobId = null;
    this.cancelling = this.hardwareFallbackSuggested = false;
    this.percent = this.currentIndex = this.totalCount = 0;
    this.stage = this.speedText = this.currentLabel = "";
    this.errorMessage = this.lastResult = null;
  }

  reset() {
    ++this.probeRevision;
    ++this.encoderRevision;
    this.clearJob();
    this.activeTab = "split";
    this.applyTrimRange();
    this.trimMode = "lossless";
    this.trimGifFps = 12;
    this.trimGifWidth = 480;
    this.trimGifLoop = 0;
    this.trimSnapshotFormat = "png";
    this.trimOutputDir = this.trimOutputName = "";
    this.audioFormat = "mp3";
    this.audioExtractBitrateKbps = 192;
    this.audioNormalizeLoudness = this.audioUseTrimRange = false;
    this.audioTargetLufs = -14;
    this.audioOutputDir = this.audioOutputName = "";
    this.subtitleMode = "soft";
    this.subtitlePath = this.subtitleLanguage = this.subtitleOutputDir = this.subtitleOutputName = "";
    this.clearMergeClips();
    this.mergeMode = "lossless";
    this.mergeOutputDir = this.mergeOutputName = "";
    this.sourcePath = this.splitOutputDir = this.compressOutputDir = this.compressOutputName = "";
    this.probeInfo = this.probeError = null;
    this.probing = this.encodersLoaded = false;
    this.encoders = [software];
    this.selectedChapterIndices = [];
    this.targetMb = 10;
    this.maxHeight = this.audioKbps = null;
    this.encoder = "software";
  }
}

export const studioStore = new StudioStore();
