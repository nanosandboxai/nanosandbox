// The window's own controls (the native title bar is hidden: tauri.conf.json
// `decorations: false`). Every action goes through the Tauri window API with
// the narrow `core:window:allow-*` permissions in capabilities/default.json.
import { getCurrentWindow } from "@tauri-apps/api/window";
import { toApiError } from "./ipc/client";

/** What a window control (or ⌘M / ⌃⌘F, a double-click on the bar) does. */
export type WindowAction = "close" | "minimize" | "zoom" | "fullscreen";

/**
 * Close (the app quits; sandboxes keep running), minimise, zoom (toggle
 * maximised) or toggle full screen. A failure is logged, never thrown: the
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
        await w.toggleMaximize();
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
