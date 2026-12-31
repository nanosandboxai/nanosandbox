// The menu's own state and its list of projects (nsb-rail).
import type { AddOnPlace } from "./ipc/bindings/AddOnPlace";
import type { SandboxRow } from "./ipc/bindings/SandboxRow";
import { placeRows, placeState, type PlaceRow } from "./places";
import { UNCATEGORIZED, projectName, projectOf, projectOfPlaceRow, type Project } from "./projects";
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
  /** Its row, when it runs in a place. */
  away: PlaceRow | null;
  /** The icon of where it runs, when that is not where its project is. */
  icon: WhereIcon | null;
}

/** Where something runs: this computer, or a place. */
export type WhereIcon = "laptop" | "cloud";

export interface MenuProject {
  path: string;
  name: string;
  /** The icon of where its new sandboxes run; null: they can only run here, or it is no project. */
  icon: WhereIcon | null;
  /** Why it can't be used now, or null. */
  off: string | null;
  sandboxes: MenuSandbox[];
}

function tone(row: SandboxRow): MenuSandbox["tone"] {
  if (row.state === "error") return "failed";
  if (isStopped(row)) return "";
  return row.state === "running" ? "running" : "starting";
}

const PLACE_TONES = { "": "running", w: "starting", i: "", e: "failed" } as const;

/** How many projects without a sandbox the menu lists (the last used ones). */
export const MENU_IDLE = 3;

/**
 * The menu's projects by name, each with its sandboxes: every one that has a
 * sandbox, the `selected` one, and the {@link MENU_IDLE} last used others.
 * The sandboxes without a project come last, as {@link UNCATEGORIZED}. `query`
 * looks through all of them, and keeps the sandboxes whose own or whose
 * project's name contains it. Without `places` and projects in them nothing says where it runs.
 */
export function menuProjects(rows: readonly SandboxRow[], query = "", known: readonly Project[] = [], selected: string | null = null, places: readonly AddOnPlace[] = []): MenuProject[] {
  const wheres = places.length > 0 || known.some((p) => p.away);
  const where = (p: Project | undefined): WhereIcon => (p?.away ? "cloud" : "laptop");
  const q = query.trim().toLowerCase();
  const groups = new Map<string, MenuProject>();
  const put = (path: string, its: Omit<MenuSandbox, "icon">): void => {
    const project = known.find((p) => p.id === path);
    const name = path === "" ? UNCATEGORIZED : (project?.name ?? projectName(path));
    if (q && !its.name.toLowerCase().includes(q) && !name.toLowerCase().includes(q)) return;
    const group = groups.get(path) ?? { path, name, icon: wheres && path !== "" ? where(project) : null, off: project?.away?.off ?? null, sandboxes: [] };
    const at: WhereIcon = its.away ? "cloud" : "laptop";
    group.sandboxes.push({ ...its, icon: at === where(project) ? null : at });
    groups.set(path, group);
  };
  for (const row of rows) put(projectOf(row) ?? "", { name: row.name, tone: tone(row), word: row.state, up: blocked("open", row) === null, away: null });
  for (const row of placeRows(places)) {
    const { text, dot } = placeState(row);
    put(projectOfPlaceRow(row, known)?.id ?? "", { name: row.box.name, tone: PLACE_TONES[dot], word: text, up: false, away: row });
  }
  let idle = 0;
  for (const p of known) {
    if (groups.has(p.id)) continue;
    if (q ? !p.name.toLowerCase().includes(q) : p.id !== selected && ++idle > MENU_IDLE) continue;
    groups.set(p.id, { path: p.id, name: p.name, icon: wheres ? where(p) : null, off: p.away?.off ?? null, sandboxes: [] });
  }
  return [...groups.values()].sort((a, b) => Number(a.path === "") - Number(b.path === "") || a.name.localeCompare(b.name));
}
