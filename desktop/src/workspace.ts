// Pure helpers for the Workspace view (no DOM, no IPC).
import type { Pane } from "./ipc/bindings/Pane";
import type { WorkspaceSnapshot } from "./ipc/bindings/WorkspaceSnapshot";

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

/** ⌘1–9 focus, ⌘⏎ zoom, ⌘W hide, ⌘⇧K kill, ⌘K palette. */
export function workspaceKey(e: Pick<KeyboardEvent, "metaKey" | "shiftKey" | "altKey" | "ctrlKey" | "key">): WorkspaceKey | null {
  if (!e.metaKey || e.altKey || e.ctrlKey) return null;
  const key = e.key.toLowerCase();
  if (!e.shiftKey && /^[1-9]$/.test(key)) return { kind: "focus", index: Number(key) - 1 };
  if (!e.shiftKey && key === "enter") return { kind: "zoom" };
  if (!e.shiftKey && key === "w") return { kind: "hide" };
  if (e.shiftKey && key === "k") return { kind: "kill" };
  if (!e.shiftKey && key === "k") return { kind: "palette" };
  return null;
}
