/** Parses yt-dlp release versions: `YYYY.MM.DD` with an optional build number. */
function parseVersion(version: string): number[] | null {
  return /^\d{4}(\.\d+){2,3}$/.test(version) ? version.split(".").map(Number) : null;
}

/** False for unknown formats, so custom builds never trigger an update notice. */
export function isNewerYtdlpVersion(current: string, candidate: string): boolean {
  const a = parseVersion(current.trim());
  const b = parseVersion(candidate.trim());
  if (!a || !b) return false;
  for (let i = 0; i < 4; i++) {
    const diff = (b[i] ?? 0) - (a[i] ?? 0);
    if (diff !== 0) return diff > 0;
  }
  return false;
}
