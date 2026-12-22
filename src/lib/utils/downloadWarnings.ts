import type { DownloadResult } from "../api/types";
import { t } from "../i18n/index.svelte";

export function downloadWarnings({
  failed_count = 0, existing_file_count = 0,
}: Pick<DownloadResult, "failed_count" | "existing_file_count">): string {
  return [
    failed_count > 0 && t("download.failedCount", { count: failed_count }),
    existing_file_count > 0 && t("download.existingCount", { count: existing_file_count }),
  ].filter(Boolean).join(" ");
}

export function downloadNotice(result: DownloadResult | null): string {
  if (!result) return "";
  const warnings = downloadWarnings(result);
  if (!warnings) return "";
  const downloaded = Math.max(0, result.items.length - (result.existing_file_count ?? 0));
  const skipped = result.skipped_archive_count;
  const summary = skipped > 0
    ? t("download.completedWithSkippedToast", { downloaded, skipped })
    : t("download.downloadedCount", { downloaded });
  return [summary, warnings].join(" ");
}
