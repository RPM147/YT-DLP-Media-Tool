import type { FormatOption } from "../api/types";

export function codecFamily(raw?: string | null): string {
  const codec = raw?.trim() ?? "";
  switch (codec.toLowerCase().split(".")[0]) {
    case "none": return "";
    case "avc1": case "h264": return "H.264";
    case "vp09": case "vp9": return "VP9";
    case "av01": case "av1": return "AV1";
    case "hev1": case "hvc1": case "hevc": return "HEVC";
    case "mp4a": case "aac": return "AAC";
    case "opus": return "Opus";
    default: return codec;
  }
}

function compareVideo(a: FormatOption, b: FormatOption): number {
  return (b.height ?? 0) - (a.height ?? 0)
    || (b.fps ?? 0) - (a.fps ?? 0)
    || (b.vbr ?? b.tbr ?? 0) - (a.vbr ?? a.tbr ?? 0);
}

function preferredAudio(stream: FormatOption): number {
  return Number(/\b(default|original)\b/i.test(stream.format_note ?? ""));
}

export function classifyStreams(formats: FormatOption[]) {
  const videoOnly: FormatOption[] = [];
  const audioOnly: FormatOption[] = [];
  const muxed: FormatOption[] = [];
  for (const format of formats) {
    if (format.ext.toLowerCase() === "mhtml") continue;
    const video = codecFamily(format.vcodec);
    const audio = codecFamily(format.acodec);
    if (video && audio) muxed.push(format);
    else if (video) videoOnly.push(format);
    else if (audio) audioOnly.push(format);
  }
  videoOnly.sort(compareVideo);
  muxed.sort(compareVideo);
  audioOnly.sort((a, b) => preferredAudio(b) - preferredAudio(a)
    || (b.abr ?? b.tbr ?? 0) - (a.abr ?? a.tbr ?? 0));
  return { videoOnly, audioOnly, muxed };
}

export function videoCodecs(formats: FormatOption[]): string[] {
  return [...new Set(formats.map((f) => codecFamily(f.vcodec)).filter(Boolean))];
}

export function audioLanguages(formats: FormatOption[]): string[] {
  return [...new Set(formats.map((f) => f.language?.trim() || "").filter(Boolean))];
}

export function estimateStreamBytes(stream: FormatOption, duration?: number | null) {
  if (stream.filesize != null) return { bytes: stream.filesize, approximate: false };
  const rate = stream.tbr ?? stream.vbr ?? stream.abr;
  const bytes = stream.filesize_approx ?? (duration && rate ? Math.round(duration * rate * 1000 / 8) : null);
  return { bytes, approximate: bytes != null };
}

// Same concrete ID grammar as ytdlp::args::validate_custom_format_selector.
export function isStreamId(id: string): boolean {
  return /^[a-zA-Z0-9][a-zA-Z0-9._:-]{0,79}$/.test(id) && id !== "bestvideo" && id !== "bestaudio";
}

export function composeSelector({ video, audio, muxed, audioOnly = false }: {
  video?: string | null;
  audio?: string | null;
  muxed?: string | null;
  audioOnly?: boolean;
}): string | null {
  if (audioOnly) return audio && isStreamId(audio) ? audio : null;
  if (muxed) return isStreamId(muxed) ? muxed : null;
  if ((!video && !audio) || (video && !isStreamId(video)) || (audio && !isStreamId(audio))) return null;
  return (video || "bestvideo") + "+" + (audio || "bestaudio");
}

export function containerHint(format: string, streams: FormatOption[]): "streams.mp4Hint" | "streams.webmHint" | null {
  if (format === "mp4" && streams.some((f) =>
    codecFamily(f.vcodec) === "VP9" || codecFamily(f.acodec) === "Opus")) return "streams.mp4Hint";
  if (format === "webm" && streams.some((f) =>
    ["H.264", "HEVC"].includes(codecFamily(f.vcodec)) || codecFamily(f.acodec) === "AAC")) return "streams.webmHint";
  return null;
}
