import type { TranscriptPreviewResult } from "../api";

export function stripTranscriptTimestamps(text: string): string {
  return text.replace(/(^|\n)[ \t]*\[(?:\d{2,3}:)?\d{2}:\d{2}\][ \t]*/g, "$1");
}

export function estimateTokenCount(words: number, chars: number): number {
  return words === 0 && chars === 0 ? 0 : Math.max(Math.ceil(words * 1.3), Math.ceil(chars / 4));
}

export function formatTranscriptForLlm(preview: TranscriptPreviewResult) {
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
  body = stripTranscriptTimestamps(body).trim().replace(/\n{3,}/g, "\n\n");
  const text = header.join("\n") + (body ? "\n\n" + body : "");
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
