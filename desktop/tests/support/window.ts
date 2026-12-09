// Test-only stand-in for `@tauri-apps/api/window` (the window controls,
// ⌘M / ⌃⌘F and the bar's double-click). Use from a test file with
//   vi.mock("@tauri-apps/api/window", async () => (await import("./support/window")).windowModule());
// and read `windowCalls` (cleared by `resetWindow`).

/** Every window call, in order: `close`, `minimize`, `toggleMaximize`, `setFullscreen:true|false`. */
export const windowCalls: string[] = [];

/** The fake window's state. */
export const windowState = { fullscreen: false };

export function resetWindow(): void {
  windowCalls.length = 0;
  windowState.fullscreen = false;
}

/** The module's `getCurrentWindow`, answering the calls the app makes. */
export function windowModule() {
  const current = {
    close: async () => void windowCalls.push("close"),
    minimize: async () => void windowCalls.push("minimize"),
    toggleMaximize: async () => void windowCalls.push("toggleMaximize"),
    isFullscreen: async () => windowState.fullscreen,
    setFullscreen: async (on: boolean) => {
      windowCalls.push(`setFullscreen:${on}`);
      windowState.fullscreen = on;
    }
  };
  return { getCurrentWindow: () => current };
}
