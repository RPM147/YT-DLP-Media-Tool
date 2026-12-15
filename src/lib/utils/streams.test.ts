import { describe, expect, it } from "vitest";
import type { FormatOption } from "../api/types";
import { audioLanguages, classifyStreams, codecFamily, composeSelector, containerHint, estimateStreamBytes, videoCodecs } from "./streams";

const video = { format_id: "137", ext: "mp4", vcodec: "avc1.4D", height: 1080, fps: 30, vbr: 2000 };
const audio = { format_id: "140", ext: "m4a", acodec: "mp4a.40.2", language: "en", abr: 128 };

describe("stream selection", () => {
  it("excludes storyboards and sorts by quality and preferred audio without mutating inputs", () => {
    const formats: FormatOption[] = [
      video, audio, { ...video, format_id: "18", acodec: "opus" },
      { ...video, format_id: "a", fps: 60, acodec: "none" },
      { ...video, format_id: "b", height: 1440 }, { ...video, format_id: "c", vbr: 2500 },
      { ...audio, format_id: "d", vcodec: "none", format_note: "Original", abr: 64 },
      { ...audio, format_id: "e", format_note: "default", abr: 96 },
      { ...audio, format_id: "f", abr: null, tbr: 192 },
      { ...video, ext: "mhtml" }, { format_id: "sb", ext: "jpg", vcodec: "none", acodec: "none" },
      { format_id: "empty", ext: "png" },
    ];
    const { videoOnly, audioOnly, muxed } = classifyStreams(formats);
    expect(videoOnly.map((s) => s.format_id)).toEqual(["b", "a", "c", "137"]);
    expect(audioOnly.map((s) => s.format_id)).toEqual(["e", "d", "f", "140"]);
    expect(muxed.map((s) => s.format_id)).toEqual(["18"]);
    expect(formats[0]).toBe(video);
  });

  it("labels codecs and deduplicates filters", () => {
    expect(["avc1.4D", "vp09.00", "vp9", "av01.2", "hev1", "hvc1.1", "mp4a.40", "opus", "flac"]
      .map(codecFamily)).toEqual(["H.264", "VP9", "VP9", "AV1", "HEVC", "HEVC", "AAC", "Opus", "flac"]);
    expect(videoCodecs([video, audio, video, { ...video, vcodec: "vp9" }])).toEqual(["H.264", "VP9"]);
    expect(audioLanguages([audio, video, audio, { ...audio, language: " tr " }])).toEqual(["en", "tr"]);
  });

  it("distinguishes exact, approximate, derived and missing sizes", () => {
    expect(estimateStreamBytes({ ...video, filesize: 0, filesize_approx: 8 }, 2)).toEqual({ bytes: 0, approximate: false });
    expect(estimateStreamBytes({ ...video, filesize_approx: 8 }, 2)).toEqual({ bytes: 8, approximate: true });
    expect(estimateStreamBytes({ ...video, tbr: 1000 }, 2)).toEqual({ bytes: 250000, approximate: true });
    expect(estimateStreamBytes(video, 2).bytes).toBe(500000);
    expect(estimateStreamBytes(audio, 2).bytes).toBe(32000);
    expect(estimateStreamBytes(audio).bytes).toBeNull();
  });

  it("composes only selectors accepted by the backend", () => {
    expect(composeSelector({})).toBeNull();
    expect(composeSelector({ video: "137", audio: "140" })).toBe("137+140");
    expect(composeSelector({ video: "137" })).toBe("137+bestaudio");
    expect(composeSelector({ audio: "140" })).toBe("bestvideo+140");
    expect(composeSelector({ muxed: "18", video: "137" })).toBe("18");
    expect(composeSelector({ audioOnly: true, audio: "a-1:2", video: "137" })).toBe("a-1:2");
    expect(composeSelector({ audioOnly: true, video: "137" })).toBeNull();
    for (const id of ["bestvideo", "bestaudio", "-x", "a+b", "ü", "x".repeat(81), "137/18"]) {
      expect(composeSelector({ video: id, audio: "140" })).toBeNull();
    }
  });

  it("hints only for problematic stream and container combinations", () => {
    expect(containerHint("mp4", [video, audio])).toBeNull();
    expect(containerHint("mp4", [{ ...video, vcodec: "vp9" }])).toBe("streams.mp4Hint");
    expect(containerHint("mp4", [{ ...audio, acodec: "opus" }])).toBe("streams.mp4Hint");
    expect(containerHint("webm", [video])).toBe("streams.webmHint");
    expect(containerHint("mkv", [video, audio])).toBeNull();
  });
});
