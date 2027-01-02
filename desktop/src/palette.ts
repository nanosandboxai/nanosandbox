// Pure helpers for the ⌘K palette (no DOM, no IPC).
import type { Pane } from "./ipc/bindings/Pane";
import type { PaletteItem } from "./ipc/bindings/PaletteItem";
import type { SandboxRow } from "./ipc/bindings/SandboxRow";
import { duration } from "./format";
import { shortId } from "./panes";
import { blocked, busyReason, isStopped, type Control, snapshotted } from "./sandboxes";
import { keyHint } from "./key-hints";

/** An app action the palette offers (not a slash command). */
export type AppAction = "newSandbox" | "importSandbox" | "nextTab" | "prevTab" | "layoutTabs" | "layoutGrid";

/** What choosing a row does. */
export type PaletteAction =
  | { kind: "run"; line: string }
  | { kind: "fill"; line: string }
  | { kind: "view"; view: string }
  | { kind: "sandbox"; name: string }
  | { kind: "app"; action: AppAction };

export interface PaletteRow {
  label: string;
  detail: string;
  action: PaletteAction;
  /** Why it can't be run now (its sandbox's state), if it can't. */
  disabled?: string;
}

export interface PaletteGroupRows {
  title: string;
  rows: PaletteRow[];
}

/** A view the palette can jump to, with its shortcut. */
export interface GoToView {
  key: string;
  title: string;
  shortcut?: string;
}

/** An app action row: its label, shortcut and action. */
export interface ActionItem {
  title: string;
  shortcut?: string;
  action: AppAction;
}

/** The app actions (New sandbox, Import sandbox.yml, the Workspace's tabs and layout), with the platform's shortcuts. */
export function appActions(mac: boolean): ActionItem[] {
  return [
    { title: "Launch agent", shortcut: keyHint("new-sandbox", mac ? "⌘N" : "Ctrl+Shift+N", mac) || undefined, action: "newSandbox" },
    { title: "Import sandbox.yml", action: "importSandbox" },
    { title: "Next tab", shortcut: keyHint("next-tab", mac ? "⌘⇧]" : "Ctrl+Tab", mac) || undefined, action: "nextTab" },
    { title: "Previous tab", shortcut: keyHint("prev-tab", mac ? "⌘⇧[" : "Ctrl+Shift+Tab", mac) || undefined, action: "prevTab" },
    { title: "Layout: Tabs", action: "layoutTabs" },
    { title: "Layout: Grid", action: "layoutGrid" }
  ];
}

/** `/kill [n|name]` takes optional arguments; `/exec <cmd>` needs one. */
function needsArgument(pattern: string): boolean {
  return /\s</.test(pattern);
}

/** `panel 0 · running 14m` for a pane argument. */
export function paneDetail(index: number, pane: Pane | undefined, row: SandboxRow | undefined, now: number): string {
  if (!pane) return `panel ${index}`;
  let state: string;
  // The core's state for its sandbox, when that is not just running.
  if (row && (row.state === "paused" || snapshotted(row) || busyReason(row))) return `panel ${index} · ${snapshotted(row) ? "snapshotting" : row.state}`;
  switch (pane.status.kind) {
    case "Loading":
      state = "starting";
      break;
    case "Connected": {
      const up = row?.started_at_ms ? duration(now - row.started_at_ms) : null;
      state = up ? `running ${up}` : "running";
      break;
    }
    case "Exited":
      state = "exited";
      break;
    case "Error":
      state = "failed";
      break;
    case "Stopping":
      state = "stopping";
      break;
    case "Stopped":
      state = pane.status.failed ? "failed" : "stopped";
      break;
  }
  return `panel ${index} · ${state}`;
}

/** What each lifecycle command asks of its sandbox. */
const COMMAND_CONTROL: Record<string, Control> = { "/stop": "stop", "/kill": "kill", "/restart": "restart", "/pause": "pause", "/resume": "resume" };

/** Why `command` can't be run on the pane's sandbox now, in the state the core sent (the same rule as the buttons). */
export function commandBlocked(command: string | null | undefined, pane: Pane | undefined, row: SandboxRow | undefined): string | null {
  const control = command ? COMMAND_CONTROL[command] : undefined;
  if (!control || !pane || !row) return null;
  // `/kill` on a pane whose sandbox has stopped closes the pane.
  if (control === "kill" && isStopped(row)) return null;
  return blocked(control, row);
}

/** Text matched against go-to targets: the query without a leading `/`. */
function needle(query: string): string {
  return query.trim().replace(/^\//, "").toLowerCase();
}

/**
 * Group the backend's completions (Commands, Arguments for /x), add the
 * Go to targets (views and sandboxes whose name, image or shortcut match)
 * and, unless the query is a /command, the matching app Actions.
 */
export function paletteGroups(
  query: string,
  items: readonly PaletteItem[],
  panes: readonly Pane[],
  sandboxes: readonly SandboxRow[],
  views: readonly GoToView[],
  now: number,
  actions: readonly ActionItem[] = []
): PaletteGroupRows[] {
  const groups: PaletteGroupRows[] = [];
  const commands = items.filter((i) => i.group === "Command");
  if (commands.length > 0) {
    groups.push({
      title: "Commands",
      rows: commands.map((c) => ({
        label: c.label,
        detail: c.detail,
        action: needsArgument(c.label) ? { kind: "fill", line: `${c.insert} ` } : { kind: "run", line: c.insert }
      }))
    });
  }
  const args = items.filter((i) => i.group === "Argument");
  if (args.length > 0) {
    groups.push({
      title: `Arguments for ${args[0].command ?? ""}`.trim(),
      rows: args.map((a) => {
        const index = panes.findIndex((p) => p.id === a.pane_id);
        const pane = index >= 0 ? panes[index] : undefined;
        const row = pane ? sandboxes.find((s) => s.name === pane.sandbox) : undefined;
        const off = commandBlocked(a.command, pane, row);
        return {
          label: pane?.agent ? `${pane.agent} · ${shortId(pane)}` : a.label,
          detail: off ?? (pane ? paneDetail(index, pane, row, now) : a.detail),
          action: { kind: "run", line: a.insert },
          ...(off ? { disabled: off } : {})
        };
      })
    });
  }
  const q = needle(query);
  if (q !== "" || query.trim() === "") {
    const rows: PaletteRow[] = [];
    for (const v of views) {
      if (v.title.toLowerCase().includes(q)) rows.push({ label: v.title, detail: v.shortcut ?? "", action: { kind: "view", view: v.key } });
    }
    for (const s of sandboxes) {
      if (q !== "" && (s.name.toLowerCase().includes(q) || s.image.toLowerCase().includes(q))) {
        rows.push({ label: s.name, detail: `sandbox · ${s.image.replace(/^.*\//, "")}`, action: { kind: "sandbox", name: s.name } });
      }
    }
    if (rows.length > 0) groups.push({ title: "Go to", rows: rows.slice(0, 8) });
  }
  if (!query.trim().startsWith("/")) {
    const rows = actions
      .filter((a) => a.title.toLowerCase().includes(q))
      .map((a): PaletteRow => ({ label: a.title, detail: a.shortcut ?? "", action: { kind: "app", action: a.action } }));
    if (rows.length > 0) groups.push({ title: "Actions", rows });
  }
  return groups;
}
