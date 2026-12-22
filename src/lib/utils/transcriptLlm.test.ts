import { describe, expect, it } from "vitest";
import type { TranscriptPreviewResult } from "../api";
import { setLanguage } from "../i18n/index.svelte";
import { parseTranscriptLineTimestamp, findMatchingLocalMediaForTranscript, getBuiltinPromptRecipes, BUILTIN_CLEAN_RECIPE_ID, estimateTokenCount, formatTranscriptForLlm, stripTranscriptTimestamps } from "./transcriptLlm";

const preview: TranscriptPreviewResult = {
  file: {
    title: "A lesson", path: "C:/lesson.md", relative_path: "lesson.md", file_name: "lesson.md",
    basename: "lesson", format: "md", timestamps: true, size_bytes: 250, channel_slug: "slug",
  },
  content: "---\nsecret: ignored\n---",
  body: "# A lesson\r\n\r\n[00:00:01] Hello!\r\n\r\n\r\n[01:23]\tWorld",
  frontmatter: {}, line_count: 6, word_count: 2, truncated: false, matches: [], total_matches: 0,
};

describe("LLM transcript formatting", () => {
  it("matches the Rust prefix rules and preserves indentation on other lines and CRLF", () => {
    const text = "[01:23] Hi\r\n [123:00:42] there\n[01:02:03]ok\n[1:2] keep [11:22]";
    expect(stripTranscriptTimestamps(text)).toBe("Hi\r\nthere\nok\n[1:2] keep [11:22]");
    const invalid = "  [1:00:00] a\n[1234:56:78] b\n[00:00:00:00] c\n  [music]\n[00:0x] d";
    expect(stripTranscriptTimestamps(invalid)).toBe(invalid);
  });

  it("rounds up the larger of the word and character estimates", () => {
    expect(estimateTokenCount(0, 0)).toBe(0);
    expect(estimateTokenCount(3, 8)).toBe(4);
    expect(estimateTokenCount(2, 17)).toBe(5);
  });

  it("uses the cleaned body once, includes available metadata and counts the complete Markdown", () => {
    const result = formatTranscriptForLlm({
      ...preview, file: { ...preview.file, url: "https://example.org", upload_date: "20261216" },
      frontmatter: { channel: "Kanal", uploader: "other" },
    });
    const text = "# A lesson\n- Channel: Kanal\n- URL: https://example.org\n- Date: 20261216\n\nHello!\n\nWorld";
    expect(result).toEqual({ text, words: 14, tokens: Math.ceil(text.length / 4) });
  });

  it("falls back to uploader and slug, omitting absent fields", () => {
    expect(formatTranscriptForLlm({ ...preview, frontmatter: { channel: " ", uploader: "Alice" } }).text)
      .toContain("- Channel: Alice");
    expect(formatTranscriptForLlm(preview).text).toBe("# A lesson\n- Channel: slug\n\nHello!\n\nWorld");
    expect(formatTranscriptForLlm({ ...preview, file: { ...preview.file, channel_slug: null } }).text)
      .toBe("# A lesson\n\nHello!\n\nWorld");
  });
});

describe("LLM prompt recipes", () => {
  it("localizes all five built-ins with stable IDs and identical clean output", () => {
    const recipes = getBuiltinPromptRecipes();
    expect(recipes.map((r) => r.id)).toEqual([BUILTIN_CLEAN_RECIPE_ID, "builtin-summary",
      "builtin-study", "builtin-flashcards", "builtin-critique"]);
    expect(recipes[0]).toMatchObject({ prompt: "", strip_timestamps: true });
    expect(formatTranscriptForLlm(preview, recipes[0])).toEqual(formatTranscriptForLlm(preview));
    try {
      setLanguage("tr");
      getBuiltinPromptRecipes().forEach((r, i) => {
        expect(r.id).toBe(recipes[i].id);
        expect(r.name).not.toBe(recipes[i].name);
        if (i) expect(r.prompt).not.toBe(recipes[i].prompt);
      });
    } finally {
      setLanguage("en");
    }
  });

  it.each([true, false])("counts the complete output with strip_timestamps=%s", (strip_timestamps) => {
    const clean = formatTranscriptForLlm(preview);
    const recipe = { id: "x", name: "Notes", prompt: "  Write short notes.  ", strip_timestamps };
    const formatted = formatTranscriptForLlm(preview, recipe);
    const text = "Write short notes.\n\n---\n\n" + (strip_timestamps ? clean.text :
      "# A lesson\n- Channel: slug\n\n[00:00:01] Hello!\n\n[01:23]\tWorld");
    const words = text.split(/\s+/).length;
    expect(formatted).toEqual({ text, words, tokens: estimateTokenCount(words, text.length) });
    expect(formatted.tokens).toBeGreaterThan(clean.tokens);
  });
});

describe("transcript bridge", () => {
  it("preserves the exact horizontal prefix length", () => {
    const prefix = "\t [01:02:03]  \t";
    expect(parseTranscriptLineTimestamp(prefix + "🎬 start")).toEqual({
      seconds: 3723, label: "[01:02:03]", prefixLength: prefix.length, text: "🎬 start",
    });
    expect(parseTranscriptLineTimestamp("[90:59]")?.seconds).toBe(5459);
    for (const line of ["[00:60]", "[00:60:01]", "a[00:01]", "[1:2]", "\n[00:01]"])
      expect(parseTranscriptLineTimestamp(line)).toBeNull();
  });

  it("selects the newest usable media by normalized URL or exact YouTube ID", () => {
    const id = "AbC_0-12345";
    const first = { id: "1", url: "https://youtu.be/" + id, file_path: "D:/a.mp4", title: "first",
      created_at: "2025-01-01", ext: "mp4", output_dir: "D:/", size_mb: 1 };
    const second = { ...first, created_at: "2026-01-01", file_path: "D:/b.MKV", url: "https://youtube.com/shorts/" + id };
    const history = [first, second, { ...second, created_at: "2027-01-01", file_path: "D:/x.txt" }];
    expect(findMatchingLocalMediaForTranscript(history, null, id)).toBe(second.file_path);
    expect(findMatchingLocalMediaForTranscript(history, "https://www.youtube.com/watch?v=" + id)).toBe(second.file_path);
    expect(findMatchingLocalMediaForTranscript(history, null, id.slice(1))).toBeNull();
    expect(findMatchingLocalMediaForTranscript(history, "https://notyoutube.com/watch?v=" + id)).toBeNull();
    expect(findMatchingLocalMediaForTranscript([{ ...first, url: "https://example.org/v" }],
      " https://WWW.Example.org/v#t=4 ")).toBe(first.file_path);
  });
});
