export const TARGET_MB_PRESETS = [
  { mb: 10, key: "studio.discord" },
  { mb: 16, key: "studio.whatsapp" },
  { mb: 25, key: "studio.email" },
  { mb: 50, key: "studio.telegram" },
] as const;

// Keep in sync with src-tauri/src/studio/ffmpeg.rs, including the 5% container allowance.
export function computeTargetBitratesEstimate(
  durationSec: number, targetMb: number, hasAudio: boolean, audioKbpsOverride: number | null
): { ok: true; totalKbps: number; videoKbps: number; audioKbps: number }
  | { ok: false; minMb: number; reason: "invalid" | "too_small" } {
  if (!Number.isFinite(durationSec) || durationSec <= 0 || !Number.isFinite(targetMb)
    || targetMb < 0.5 || targetMb > 10240 || (audioKbpsOverride !== null &&
      (!Number.isInteger(audioKbpsOverride) || audioKbpsOverride < 32 || audioKbpsOverride > 320))) {
    return { ok: false, minMb: 0.5, reason: "invalid" };
  }
  const bitsPerMb = 1024 * 1024 * 0.95 * 8;
  const total = targetMb * bitsPerMb / (durationSec * 1000);
  const audioKbps = !hasAudio ? 0 : audioKbpsOverride ??
    (total >= 600 ? 128 : total >= 350 ? 96 : total >= 200 ? 64 : 48);
  const video = Math.floor(total - audioKbps);
  if (video < 80) {
    const minMb = Math.ceil((80 + audioKbps) * 1000 * durationSec / bitsPerMb * 10) / 10;
    return { ok: false, reason: "too_small", minMb };
  }
  return { ok: true, totalKbps: Math.min(0xffffffff, Math.floor(total)), videoKbps: Math.min(video, 100_000), audioKbps };
}
