import { invoke } from "@tauri-apps/api/core";

export interface AppInfo {
  name: string;
  version: string;
  app_id: string;
  platform: string;
}

export function formatAppBanner(info: AppInfo): string {
  return `${info.name} v${info.version} (${info.platform})`;
}

export async function fetchAppInfo(): Promise<AppInfo> {
  return invoke<AppInfo>("get_app_info");
}
