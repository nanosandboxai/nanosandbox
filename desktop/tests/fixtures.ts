import type { AppBootstrap } from "../src/ipc/bindings/AppBootstrap";

const GIB = 1024 ** 3;

/** A connected, compatible bootstrap; override runtime fields per test. */
export function bootstrapFixture(overrides: Partial<AppBootstrap["runtime"]> = {}): AppBootstrap {
  return {
    version: "0.3.0",
    runtime: {
      helper_socket: "/home/u/.nanosandbox/helper.sock",
      runtime_version: "0.3.0",
      protocol_version: "1.0.0",
      capabilities: ["lifecycle", "exec_pty"],
      source: "Running",
      compatible: true,
      runtime_exe: "/usr/local/bin/nanosb-runtime",
      app_version: "0.3.0",
      outdated: false,
      ...overrides
    },
    host: {
      cpu_count: 10,
      memory_total_bytes: 16 * GIB,
      memory_available_bytes: 8 * GIB,
      disk_free_bytes: null
    }
  };
}

/** Make `isMac()` / `isWindows()` (src/keymap.ts) see macOS, Linux or Windows. */
export function setPlatform(platform: "mac" | "linux" | "windows"): void {
  const platforms = { mac: "MacIntel", linux: "Linux x86_64", windows: "Win32" };
  const agents = {
    mac: "Mozilla/5.0 (Macintosh; Intel Mac OS X 14_0)",
    linux: "Mozilla/5.0 (X11; Linux x86_64)",
    windows: "Mozilla/5.0 (Windows NT 10.0; Win64; x64)"
  };
  Object.defineProperty(navigator, "platform", { value: platforms[platform], configurable: true });
  Object.defineProperty(navigator, "userAgent", { value: agents[platform], configurable: true });
}
