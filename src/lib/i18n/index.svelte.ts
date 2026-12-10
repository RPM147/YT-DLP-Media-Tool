import type { AppLanguage } from "../api/types";
import { en, type TranslationKey } from "./en";
import { tr } from "./tr";

export type { TranslationKey };

const dictionaries: Record<AppLanguage, Record<TranslationKey, string>> = {
  en,
  tr,
};

let currentLanguage = $state<AppLanguage>("en");

export function getLanguage(): AppLanguage {
  return currentLanguage;
}

export function setLanguage(lang: AppLanguage): void {
  currentLanguage = lang === "tr" ? "tr" : "en";
  if (typeof document !== "undefined") {
    document.documentElement.lang = currentLanguage;
  }
}

export function toggleLanguage(): AppLanguage {
  const next: AppLanguage = currentLanguage === "en" ? "tr" : "en";
  setLanguage(next);
  return next;
}

export function t(
  key: TranslationKey,
  params?: Record<string, string | number>
): string {
  const dict = dictionaries[currentLanguage] ?? dictionaries.en;
  let template: string = dict[key] ?? dictionaries.en[key] ?? key;

  if (params) {
    for (const [paramKey, paramValue] of Object.entries(params)) {
      template = template.replaceAll(`{${paramKey}}`, String(paramValue));
    }
  }

  return template;
}

export const i18n = {
  get language(): AppLanguage {
    return currentLanguage;
  },
  setLanguage,
  toggleLanguage,
  t,
};
