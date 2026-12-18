// Test-only stand-in for `@tauri-apps/api/window` (the window controls,
// ⌘M / ⌃⌘F and the bar's double-click). Use from a test file with
//   vi.mock("@tauri-apps/api/window", async () => (await import("./support/window")).windowModule());
// and read `windowCalls` (cleared by `resetWindow`).

/** Every window call, in order: `close`, `minimize`, `setFullscreen:true|false` (zoom is the core's `window_zoom`, stubbed per test). */
export const windowCalls: string[] = [];

/** The fake window's state. */
export const windowState = { fullscreen: false, maximized: false, maximizedReads: 0 };

/** The `onResized` callbacks the app registered (call them to fake a resize). */
export const resizeListeners: Array<() => void> = [];

export function resetWindow(): void {
  windowCalls.length = 0;
  windowState.fullscreen = false;
  windowState.maximized = false;
  windowState.maximizedReads = 0;
  resizeListeners.length = 0;
}

/** The module's `getCurrentWindow`, answering the calls the app makes. */
export function windowModule() {
  const current = {
    close: async () => void windowCalls.push("close"),
    minimize: async () => void windowCalls.push("minimize"),
    isFullscreen: async () => windowState.fullscreen,
    isMaximized: async () => {
      windowState.maximizedReads++;
      return windowState.maximized;
    },
    onResized: async (cb: () => void) => {
      resizeListeners.push(cb);
      return () => void resizeListeners.splice(resizeListeners.indexOf(cb), 1);
    },
    setFullscreen: async (on: boolean) => {
      windowCalls.push(`setFullscreen:${on}`);
      windowState.fullscreen = on;
    }
  };
  return { getCurrentWindow: () => current };
}
