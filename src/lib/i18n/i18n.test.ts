import { beforeEach, describe, expect, it } from "vitest";
import { en } from "./en";
import { tr } from "./tr";
import { getLanguage, setLanguage, t, toggleLanguage } from "./index.svelte";

function extractPlaceholders(template: string): string[] {
  const matches = template.match(/\{[a-zA-Z0-9_]+\}/g) ?? [];
  return Array.from(new Set(matches)).sort();
}

describe("i18n EN/TR dictionary and reactive t()", () => {
  beforeEach(() => {
    setLanguage("en");
  });

  it("defaults to English (en) and updates html lang attribute", () => {
    expect(getLanguage()).toBe("en");
    expect(document.documentElement.lang).toBe("en");
    expect(t("nav.download")).toBe("Download");
  });

  it("switches to Turkish (tr) and toggles cleanly back to English", () => {
    setLanguage("tr");
    expect(getLanguage()).toBe("tr");
    expect(document.documentElement.lang).toBe("tr");
    expect(t("nav.download")).toBe("İndir");
    expect(t("nav.transcripts")).toBe("Transkriptler");

    const next = toggleLanguage();
    expect(next).toBe("en");
    expect(t("nav.transcripts")).toBe("Transcripts");
  });

  it("interpolates named parameters in both EN and TR", () => {
    expect(t("drop.importedDetails", { added: 3, duplicates: 1, skipped: 2 })).toBe(
      "Imported 3 URL(s) (1 duplicates, 2 skipped)"
    );
    setLanguage("tr");
    expect(t("drop.importedDetails", { added: 3, duplicates: 1, skipped: 2 })).toBe(
      "3 URL eklendi (1 tekrar, 2 atlandı)"
    );
  });

  it("translates queue actions and export counts", () => {
    expect([t("common.pause"), t("common.resume")]).toEqual(["Pause", "Resume"]);
    expect(t("queue.exportSuccess", { count: 2 })).toContain("2");
    setLanguage("tr");
    expect([t("common.pause"), t("common.resume")]).toEqual(["Duraklat", "Devam Et"]);
    expect(t("queue.exportSuccess", { count: 2 })).toContain("2");
  });

  it("maintains 100% key parity and placeholder parity between EN and TR", () => {
    const enKeys = Object.keys(en).sort();
    const trKeys = Object.keys(tr).sort();
    expect(trKeys).toEqual(enKeys);

    for (const key of enKeys as (keyof typeof en)[]) {
      expect(en[key].trim().length, `empty EN key ${key}`).toBeGreaterThan(0);
      expect(tr[key].trim().length, `empty TR key ${key}`).toBeGreaterThan(0);
      expect(
        extractPlaceholders(tr[key]),
        `placeholder mismatch for key "${key}"`
      ).toEqual(extractPlaceholders(en[key]));
    }
  });
});
