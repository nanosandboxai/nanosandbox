// The window's own controls (the native title bar is hidden: tauri.conf.json
// `decorations: false`). Every action goes through the Tauri window API with
// the narrow `core:window:allow-*` permissions in capabilities/default.json.
import { getCurrentWindow } from "@tauri-apps/api/window";
import { call, toApiError } from "./ipc/client";

/**
 * What a window control (or ⌘M / ⌃⌘F) does; `bar-double-click` is a
 * double-click on empty bar space, which follows the user's macOS setting
 * (Fill, Minimize or nothing).
 */
export type WindowAction = "close" | "minimize" | "zoom" | "bar-double-click" | "fullscreen";

/**
 * Close (the app quits; sandboxes keep running), minimise, zoom (macOS:
 * the system's Fill, the screen's whole visible frame with no gaps, and
 * back; elsewhere: toggle maximised; `window_zoom` in the core) or toggle
 * full screen. A failure is logged, never thrown: the
 * window simply stays as it is.
 */
export async function windowAction(action: WindowAction): Promise<void> {
  try {
    const w = getCurrentWindow();
    switch (action) {
      case "close":
        await w.close();
        return;
      case "minimize":
        await w.minimize();
        return;
      case "zoom":
      case "bar-double-click":
        await call<void>("window_zoom", { doubleClick: action === "bar-double-click" });
        return;
      case "fullscreen":
        await w.setFullscreen(!(await w.isFullscreen()));
        return;
    }
  } catch (err) {
    console.warn(`nanosb: window ${action} failed: ${toApiError(err).message}`);
  }
}

/** The attribute Tauri's drag script reads: a press on such an element drags the window. */
export const DRAG_REGION = "data-tauri-drag-region";

/** Whether `e` was pressed on a drag region itself (empty bar space, a separator), not on a control. */
export function onDragRegion(e: Event): boolean {
  const target = e.composedPath()[0];
  return target instanceof HTMLElement && target.hasAttribute(DRAG_REGION);
}

/**
 * Call `onChange` with whether the window is maximised now and after every
 * resize (Windows' Maximize / Restore down glyph). Returns the function that
 * stops listening. A failure is logged: the glyph then stays as it is.
 */
export function watchMaximized(onChange: (maximized: boolean) => void): () => void {
  let stopped = false;
  let unlisten: (() => void) | null = null;
  // A drag-resize fires dozens of events: one read at a time, one more after it if any came meanwhile.
  let reading = false;
  let again = false;
  const read = async (): Promise<void> => {
    if (reading) {
      again = true;
      return;
    }
    reading = true;
    try {
      const maximized = await getCurrentWindow().isMaximized();
      if (!stopped) onChange(maximized);
    } catch (err) {
      console.warn(`nanosb: could not read the window state: ${toApiError(err).message}`);
    } finally {
      reading = false;
      if (again && !stopped) {
        again = false;
        void read();
      }
    }
  };
  void read();
  void getCurrentWindow()
    .onResized(() => void read())
    .then(
      (off) => {
        if (stopped) off();
        else unlisten = off;
      },
      (err: unknown) => console.warn(`nanosb: could not watch the window size: ${toApiError(err).message}`)
    );
  return () => {
    stopped = true;
    unlisten?.();
  };
}
