import { isStudioMediaPath } from "./format";
import type { HistoryEntry, LlmPromptRecipe, TranscriptPreviewResult } from "../api";
import { t } from "../i18n/index.svelte";

export const BUILTIN_CLEAN_RECIPE_ID = "builtin-clean";

export function getBuiltinPromptRecipes(): LlmPromptRecipe[] {
  return [
    { id: BUILTIN_CLEAN_RECIPE_ID, name: t("recipes.clean"), prompt: "", strip_timestamps: true },
    { id: "builtin-summary", name: t("recipes.summary"), prompt: t("recipes.summaryPrompt"), strip_timestamps: true },
    { id: "builtin-study", name: t("recipes.study"), prompt: t("recipes.studyPrompt"), strip_timestamps: true },
    { id: "builtin-flashcards", name: t("recipes.flashcards"), prompt: t("recipes.flashcardsPrompt"), strip_timestamps: true },
    { id: "builtin-critique", name: t("recipes.critique"), prompt: t("recipes.critiquePrompt"), strip_timestamps: false },
  ];
}

export function stripTranscriptTimestamps(text: string): string {
  return text.replace(/(^|\n)[ \t]*\[(?:\d{2,3}:)?\d{2}:\d{2}\][ \t]*/g, "$1");
}

export function estimateTokenCount(words: number, chars: number): number {
  return words === 0 && chars === 0 ? 0 : Math.max(Math.ceil(words * 1.3), Math.ceil(chars / 4));
}

export function formatTranscriptForLlm(preview: TranscriptPreviewResult, recipe?: LlmPromptRecipe | null) {
  const { file, frontmatter: meta } = preview;
  const title = file.title.trim() || meta.title?.trim() || file.basename;
  const channel = meta.channel?.trim() || meta.uploader?.trim() || file.channel_slug?.trim();
  const url = file.url?.trim() || meta.url?.trim();
  const date = file.upload_date?.trim() || meta.upload_date?.trim();
  // Match the Markdown metadata labels used by the Rust merge exporter.
  const heading = "# " + title;
  const header = [heading];
  if (channel) header.push("- Channel: " + channel);
  if (url) header.push("- URL: " + url);
  if (date) header.push("- Date: " + date);

  let body = preview.body.replace(/\r\n?/g, "\n").trim();
  if (body === heading || body.startsWith(heading + "\n")) body = body.slice(heading.length);
  const strip = recipe?.strip_timestamps ?? true;
  if (strip) body = stripTranscriptTimestamps(body);
  body = body.trim().replace(/\n{3,}/g, "\n\n");
  const prompt = recipe?.prompt?.trim();
  const text = (prompt ? prompt + "\n\n---\n\n" : "") + header.join("\n") + (body ? "\n\n" + body : "");
  // Count Unicode characters and words without allocating large arrays for long previews.
  let words = 0;
  let chars = 0;
  let inWord = false;
  for (const char of text) {
    chars++;
    const space = /\s/.test(char);
    if (!space && !inWord) words++;
    inWord = !space;
  }
  return { text, words, tokens: estimateTokenCount(words, chars) };
}

export interface ParsedTranscriptTimestamp {
  label: string;
  seconds: number;
  text: string;
  prefixLength: number;
}

export function parseTranscriptLineTimestamp(line: string): ParsedTranscriptTimestamp | null {
  const match = /^[ \t]*(\[(?:(\d{2,3}):)?(\d{2}):(\d{2})\])[ \t]*/.exec(line);
  if (!match) return null;
  const [, label, hours, minutes, secs] = match;
  if (+secs >= 60 || (hours && +minutes >= 60)) return null;
  const text = line.slice(match[0].length);
  const seconds = Number(hours ?? 0) * 3600 + +minutes * 60 + +secs;
  return { label, seconds, text, prefixLength: line.length - text.length };
}

function mediaSource(raw?: string | null) {
  if (!raw || !URL.canParse(raw)) return null;
  const url = new URL(raw);
  if (!["http:", "https:"].includes(url.protocol)) return null;
  url.hash = "";
  url.hostname = url.hostname.replace(/^www\./, "");
  const [, route, slug] = url.pathname.split("/");
  const id = url.hostname === "youtu.be" ? route
    : /(^|\.)youtube(?:-nocookie)?\.com$/.test(url.hostname)
      ? (["shorts", "embed", "live"].includes(route) ? slug : url.searchParams.get("v"))
      : null;
  return { url: url.href, id: id && /^[\w-]{11}$/.test(id) ? id : null };
}

export function findMatchingLocalMediaForTranscript(
  history: readonly HistoryEntry[], url?: string | null, videoId?: string | null
): string | null {
  const source = mediaSource(url);
  const id = videoId && /^[\w-]{11}$/.test(videoId) ? videoId : source?.id;
  let latest: HistoryEntry | undefined;
  for (const entry of history) {
    if (!entry.file_path || !isStudioMediaPath(entry.file_path)) continue;
    const candidate = mediaSource(entry.url);
    if (!candidate || (candidate.url !== source?.url && !(id && candidate.id === id))) continue;
    if (!latest || Date.parse(entry.created_at) > Date.parse(latest.created_at)) latest = entry;
  }
  return latest?.file_path ?? null;
}
