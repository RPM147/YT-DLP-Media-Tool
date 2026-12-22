import type { AutoRoutingRule, DownloadOptions, DownloadPreset } from "../api";
import { applyPresetToOptions } from "../presets";

export interface RoutingContext {
  url: string;
  channel?: string | null;
  title?: string | null;
  duration?: number | null;
}

export function includesIgnoreCase(value: string, query: string): boolean {
  return value.toLocaleLowerCase("tr-TR").includes(query.toLocaleLowerCase("tr-TR"))
    || value.toLowerCase().includes(query.toLowerCase());
}

export function matchRoutingRule(
  rules: readonly AutoRoutingRule[], context: RoutingContext
): AutoRoutingRule | null {
  let url: URL;
  try {
    url = new URL(context.url);
  } catch {
    return null;
  }
  if (url.protocol !== "http:" && url.protocol !== "https:") return null;
  const host = url.hostname.toLowerCase().replace(/^www\./, "");
  for (const rule of rules) {
    if (!rule.enabled || (!rule.preset_id?.trim() && !rule.output_dir?.trim())) continue;
    const pattern = rule.host_pattern?.trim();
    const query = rule.channel_contains?.trim();
    const { min_duration_secs: min, max_duration_secs: max } = rule;
    if (!pattern && !query && min == null && max == null) continue;
    if (pattern && !pattern.split(/[,\s]+/).some(part => {
      const token = part.toLowerCase().replace(/^\*\./, "").replace(/^www\./, "");
      return token && (host === token || host.endsWith("." + token));
    })) continue;
    if (query && ![context.channel, context.title].some(value =>
      value?.trim() && includesIgnoreCase(value, query))) continue;
    if (min != null || max != null) {
      const d = context.duration;
      if (d == null || !Number.isFinite(d) || d < 0) continue;
      if ((min != null && d < min) || (max != null && d > max)) continue;
    }
    return rule;
  }
  return null;
}

export function applyRoutingRuleToOptions(
  options: DownloadOptions, rule: AutoRoutingRule, presets: readonly DownloadPreset[]
): DownloadOptions {
  const preset = presets.find(p => p.id === rule.preset_id);
  const result = preset ? applyPresetToOptions(options, preset) : { ...options };
  return rule.output_dir?.trim() ? { ...result, output_dir: rule.output_dir.trim() } : result;
}
