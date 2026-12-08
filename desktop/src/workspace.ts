// Pure helpers for the Workspace view (no DOM, no IPC).
import type { Pane } from "./ipc/bindings/Pane";
import type { WorkspaceSnapshot } from "./ipc/bindings/WorkspaceSnapshot";
import { isMac, modHeld } from "./keymap";

export const EMPTY_SNAPSHOT: WorkspaceSnapshot = { panes: [], focused: null, zoomed: null, hidden: [], rows: 0, cols: 0 };

/** Panes the grid shows, in order: the zoomed one alone, else every non-hidden pane. */
export function shownPanes(snap: WorkspaceSnapshot): Pane[] {
  if (snap.zoomed !== null) return snap.panes.filter((p) => p.id === snap.zoomed);
  return snap.panes.filter((p) => !snap.hidden.includes(p.id));
}

/** A keyboard shortcut the workspace handles, or null. */
export type WorkspaceKey =
  | { kind: "focus"; index: number }
  | { kind: "zoom" }
  | { kind: "hide" }
  | { kind: "kill" }
  | { kind: "palette" };

/**
 * ⌘1–9 focus, ⌘⏎ zoom, ⌘W hide, ⌘⇧K kill, ⌘K palette — Ctrl (or Meta)
 * instead of ⌘ when not on macOS (`keymap.ts`).
 */
export function workspaceKey(
  e: Pick<KeyboardEvent, "metaKey" | "shiftKey" | "altKey" | "ctrlKey" | "key">,
  mac: boolean = isMac()
): WorkspaceKey | null {
  if (!modHeld(e, mac) || e.altKey) return null;
  const key = e.key.toLowerCase();
  if (!e.shiftKey && /^[1-9]$/.test(key)) return { kind: "focus", index: Number(key) - 1 };
  if (!e.shiftKey && key === "enter") return { kind: "zoom" };
  if (!e.shiftKey && key === "w") return { kind: "hide" };
  if (e.shiftKey && key === "k") return { kind: "kill" };
  if (!e.shiftKey && key === "k") return { kind: "palette" };
  return null;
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
 * for them. `null` = all projects, the snapshot unchanged.
 */
export function projectView(snap: WorkspaceSnapshot, project: string | null): WorkspaceSnapshot {
  if (project === null) return snap;
  const panes = snap.panes.filter((p) => sameProject(p.project, project));
  const ids = new Set(panes.map((p) => p.id));
  const zoomed = snap.zoomed !== null && ids.has(snap.zoomed) ? snap.zoomed : null;
  const hidden = snap.hidden.filter((id) => ids.has(id));
  const shown = zoomed !== null ? 1 : panes.length - hidden.length;
  return {
    panes,
    focused: snap.focused !== null && ids.has(snap.focused) ? snap.focused : null,
    zoomed,
    hidden,
    ...gridDims(shown)
  };
}
