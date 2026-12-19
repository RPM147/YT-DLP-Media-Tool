import {
  cancelStudioJob, isTauriRuntime, listStudioEncoders, parseAppError, probeMediaFile,
  runStudioChapterSplit, runStudioCompress,
  type HardwareEncoderInfo, type MediaProbeInfo, type StudioEvent, type StudioJobResult,
} from "../api";
import { t } from "../i18n/index.svelte";
import { computeTargetBitratesEstimate } from "../utils/studio";
import { logsStore } from "./logs.svelte";
import { toastStore } from "./toast.svelte";

export type StudioSubTab = "split" | "compress";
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
    if (path !== this.sourcePath) this.compressOutputName = "";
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
        this.errorMessage = t("studio.failed", { error: event.message });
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
