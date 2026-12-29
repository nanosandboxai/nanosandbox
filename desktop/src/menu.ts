// The menu's own state and its list of projects (nsb-rail).
import type { ProjectEntry } from "./ipc/bindings/ProjectEntry";
import type { SandboxRow } from "./ipc/bindings/SandboxRow";
import { projectName } from "./projects";
import { blocked, isStopped } from "./sandboxes";

const SLIM_KEY = "menu.slim";

/** Whether the menu is slim: it is, unless it was widened. */
export function savedSlim(store: Pick<Storage, "getItem"> = localStorage): boolean {
  return store.getItem(SLIM_KEY) !== "false";
}

export function saveSlim(slim: boolean, store: Pick<Storage, "setItem"> = localStorage): void {
  store.setItem(SLIM_KEY, String(slim));
}

/** A sandbox in the menu: `tone` colours its dot, `up` when its terminal can be opened. */
export interface MenuSandbox {
  name: string;
  tone: "running" | "starting" | "failed" | "";
  /** Its state, as the table says it. */
  word: string;
  up: boolean;
}

export interface MenuProject {
  path: string;
  name: string;
  sandboxes: MenuSandbox[];
}

/** The group of the sandboxes that have no project. */
export const NO_PROJECT = "No project";

function tone(row: SandboxRow): MenuSandbox["tone"] {
  if (row.state === "error") return "failed";
  if (isStopped(row)) return "";
  return row.state === "running" ? "running" : "starting";
}

/** How many projects without a sandbox the menu lists (the last used ones). */
export const MENU_IDLE = 3;

/**
 * The menu's projects by name, each with its sandboxes: every one that has a
 * sandbox, the `selected` one, and the {@link MENU_IDLE} last used others
 * whose folder is there. The sandboxes without a project come last. `query`
 * looks through all of them, and keeps the sandboxes whose own or whose
 * project's name contains it.
 */
export function menuProjects(rows: readonly SandboxRow[], query = "", known: readonly ProjectEntry[] = [], selected: string | null = null): MenuProject[] {
  const q = query.trim().toLowerCase();
  const groups = new Map<string, MenuProject>();
  for (const row of rows) {
    const path = row.project ?? "";
    const name = path === "" ? NO_PROJECT : projectName(path);
    if (q && !row.name.toLowerCase().includes(q) && !name.toLowerCase().includes(q)) continue;
    const group = groups.get(path) ?? { path, name, sandboxes: [] };
    group.sandboxes.push({ name: row.name, tone: tone(row), word: row.state, up: blocked("open", row) === null });
    groups.set(path, group);
  }
  let idle = 0;
  for (const p of known) {
    if (groups.has(p.path) || !p.exists) continue;
    if (q ? !p.name.toLowerCase().includes(q) : p.path !== selected && ++idle > MENU_IDLE) continue;
    groups.set(p.path, { path: p.path, name: p.name, sandboxes: [] });
  }
  return [...groups.values()].sort((a, b) => Number(a.path === "") - Number(b.path === "") || a.name.localeCompare(b.name));
}
