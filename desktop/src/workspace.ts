// Pure helpers for the Workspace view (no DOM, no IPC).
import type { Pane } from "./ipc/bindings/Pane";
import type { WorkspaceSnapshot } from "./ipc/bindings/WorkspaceSnapshot";
import { projectOf } from "./projects";
import { appKey, isMac, type Overrides } from "./keymap";

export const EMPTY_SNAPSHOT: WorkspaceSnapshot = { panes: [], focused: null, zoomed: null, hidden: [], rows: 0, cols: 0, layout: "tabs" };

/** The Workspace panel's width (px): default, and the splitter's range (persist.rs `DRAWER_WIDTH_*`). */
export const DRAWER_WIDTH = { default: 340, min: 260, max: 560 } as const;

/**
 * The splitter's range for a Workspace `total` px wide: 260–560, and never
 * more than half the Workspace (0 = not measured yet: no half limit). In a
 * Workspace narrower than 520 px the half limit wins over the minimum.
 */
export function drawerBounds(total: number): { min: number; max: number } {
  const half = total > 0 ? Math.floor(total / 2) : DRAWER_WIDTH.max;
  const max = Math.min(DRAWER_WIDTH.max, half);
  return { min: Math.min(DRAWER_WIDTH.min, max), max };
}

/** `width` kept within {@link drawerBounds} of a Workspace `total` px wide, in whole px. */
export function clampDrawer(width: number, total: number): number {
  const { min, max } = drawerBounds(total);
  return Math.min(max, Math.max(min, Math.round(width)));
}

/** Non-hidden panes in order: one tab each (zoom aside). */
export function visiblePanes(snap: WorkspaceSnapshot): Pane[] {
  return snap.panes.filter((p) => !snap.hidden.includes(p.id));
}

/**
 * The active tab (the TUI's `render_tabs_and_panel`, store.rs
 * `active_tab`): the focused pane when visible, else the first visible;
 * null when nothing is visible.
 */
export function activeTab(snap: WorkspaceSnapshot): number | null {
  const visible = visiblePanes(snap);
  if (snap.focused !== null && visible.some((p) => p.id === snap.focused)) return snap.focused;
  return visible[0]?.id ?? null;
}

/**
 * The pane the keyboard, drawer and ring act on: the active tab in Tabs,
 * the focused pane in the grid.
 */
export function currentPane(snap: WorkspaceSnapshot): number | null {
  return snap.layout === "tabs" ? activeTab(snap) : snap.focused;
}

/** Panes placed on screen, in order: the zoomed one alone, the active tab in Tabs, else every visible pane. */
export function shownPanes(snap: WorkspaceSnapshot): Pane[] {
  if (snap.zoomed !== null) return snap.panes.filter((p) => p.id === snap.zoomed);
  if (snap.layout === "tabs") {
    const active = activeTab(snap);
    return snap.panes.filter((p) => p.id === active);
  }
  return visiblePanes(snap);
}

/** The visible pane `step` tabs away from the current one, wrapping (Ctrl+Tab / Ctrl+Shift+Tab, the TUI's Tab). */
export function adjacentTab(snap: WorkspaceSnapshot, step: 1 | -1): number | null {
  const visible = visiblePanes(snap);
  if (visible.length === 0) return null;
  const at = visible.findIndex((p) => p.id === currentPane(snap));
  if (at < 0) return visible[step === 1 ? 0 : visible.length - 1].id;
  return visible[(at + step + visible.length) % visible.length].id;
}

/** The tab label: display name, else agent, else sandbox (the TUI's panel name). */
export function tabName(p: Pane): string {
  return p.display_name ?? p.agent ?? p.sandbox;
}

/** Whether two of `panes` share a tab label: then every tab shows its pane index (TUI `show_index`). */
export function duplicateNames(panes: readonly Pane[]): boolean {
  return new Set(panes.map(tabName)).size < panes.length;
}

/** A keyboard shortcut the workspace handles, or null. */
export type WorkspaceKey =
  | { kind: "focus"; index: number }
  | { kind: "tab"; step: 1 | -1 }
  | { kind: "zoom" }
  | { kind: "hide" }
  | { kind: "kill" }
  | { kind: "palette" };

/**
 * ⌘1–9 focus (select tab), ⌘⇧] / ⌘⇧[ next / previous tab, ⌘⏎ zoom, ⌘W
 * hide, ⌘⇧K kill, ⌘K palette on macOS; Ctrl+Shift+1–9 / PageDown / PageUp
 * / Enter / W / K (kill) / P (palette) on Linux; Ctrl+Tab / Ctrl+Shift+Tab
 * on both (`keymap.ts`), or the user's `overrides` (settings.json
 * `shortcuts`). Other plain Ctrl keys, and plain Tab, are never the app's:
 * they reach the pane.
 */
export function workspaceKey(
  e: Pick<KeyboardEvent, "metaKey" | "shiftKey" | "altKey" | "ctrlKey" | "key"> & { code?: string },
  mac: boolean = isMac(),
  overrides: Overrides = {}
): WorkspaceKey | null {
  const k = appKey(e, mac, overrides);
  // The shell's own keys (New sandbox, Open folder, the window's).
  if (k === null || k.kind === "newAgent" || k.kind === "openFolder" || k.kind === "minimize" || k.kind === "fullscreen") return null;
  return k;
}

/** Grid (rows, cols) for `n` shown panes: the TUI's auto-tiling (store.rs `grid_dims`). */
export function gridDims(n: number): { rows: number; cols: number } {
  if (n <= 0) return { rows: 0, cols: 0 };
  if (n === 1) return { rows: 1, cols: 1 };
  if (n === 2) return { rows: 1, cols: 2 };
  if (n <= 4) return { rows: 2, cols: 2 };
  if (n <= 6) return { rows: 2, cols: 3 };
  const cols = Math.ceil(Math.sqrt(n));
  return { rows: Math.ceil(n / cols), cols };
}

/** `/code/app/` and `/code/app` name the same project. */
function sameProject(a: string | null, b: string): boolean {
  return a !== null && a.replace(/\/+$/, "") === b.replace(/\/+$/, "");
}

/**
 * The Workspace as the project switcher shows it: with a project selected,
 * only panes whose project is that project (hidden ones stay hidden; a
 * focus or zoom on a pane of another project is dropped) on a grid sized
 * for them, or as their tabs. `null` = all projects, the snapshot unchanged.
 */
export function projectView(snap: WorkspaceSnapshot, project: string | null): WorkspaceSnapshot {
  if (project === null) return snap;
  const panes = snap.panes.filter((p) => sameProject(projectOf({ ...p, name: p.sandbox }), project));
  const ids = new Set(panes.map((p) => p.id));
  const zoomed = snap.zoomed !== null && ids.has(snap.zoomed) ? snap.zoomed : null;
  const hidden = snap.hidden.filter((id) => ids.has(id));
  const visible = panes.length - hidden.length;
  const shown = zoomed !== null ? 1 : snap.layout === "tabs" ? Math.min(visible, 1) : visible;
  return {
    panes,
    focused: snap.focused !== null && ids.has(snap.focused) ? snap.focused : null,
    zoomed,
    hidden,
    ...gridDims(shown),
    layout: snap.layout
  };
}
