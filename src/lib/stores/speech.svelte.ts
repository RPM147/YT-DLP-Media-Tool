import {
  cancelSpeechInstall, getSpeechStatus, installSpeechModel, parseAppError, removeSpeechModel,
  type SpeechModel, type SpeechProgress, type SpeechStatus,
} from "../api";

// The channel and its progress outlive the settings draft.
class SpeechStore {
  status = $state<SpeechStatus | null>(null);
  progress = $state<SpeechProgress | null>(null);
  downloading = $state<SpeechModel | null>(null);
  removing = $state(false);
  error = $state("");
  private revision = 0;

  get installing() {
    return this.downloading ?? this.status?.installing;
  }

  get hasModel() {
    return this.status?.models.some(model => model.installed) ?? false;
  }

  async refresh() {
    const revision = ++this.revision;
    try {
      const status = await getSpeechStatus();
      if (revision === this.revision) this.status = status;
    } catch (err) {
      if (revision === this.revision) this.error = parseAppError(err).message;
    }
  }

  async change(model: SpeechModel, action: "download" | "remove") {
    if (this.installing || this.removing) return;
    this.error = "";
    this.downloading = action === "download" ? model : null;
    this.removing = action === "remove";
    try {
      if (this.removing) {
        await removeSpeechModel(model);
      } else {
        await installSpeechModel(model, (event) => { this.progress = event; });
      }
    } catch (err) {
      const error = parseAppError(err);
      if (error.code !== "CANCELLED") this.error = error.message;
    } finally {
      await this.refresh();
      this.downloading = null;
      this.removing = false;
      this.progress = null;
    }
  }

  async cancel() {
    try {
      await cancelSpeechInstall();
    } catch (err) {
      this.error = parseAppError(err).message;
    }
  }
}

export const speechStore = new SpeechStore();
