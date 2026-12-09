import { describe, expect, it } from "vitest";
import { formatAppBanner } from "./appInfo";

describe("formatAppBanner", () => {
  it("formats application name, version, and platform", () => {
    const result = formatAppBanner({
      name: "RPM's Media Tool",
      version: "3.0.0",
      app_id: "rpms.mediatool.downloader.3.0",
      platform: "windows",
    });

    expect(result).toBe("RPM's Media Tool v3.0.0 (windows)");
  });
});
