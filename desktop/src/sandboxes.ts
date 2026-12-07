// Pure helpers for the Sandboxes view (no DOM, no IPC).
import type { SandboxRow } from "./ipc/bindings/SandboxRow";
import type { SandboxesPatch } from "./ipc/bindings/SandboxesPatch";

export type SandboxFilter = "all" | "running" | "stopped" | "agents";

export const FILTERS: readonly { key: SandboxFilter; label: string }[] = [
  { key: "all", label: "All" },
  { key: "running", label: "Running" },
  { key: "stopped", label: "Stopped" },
  { key: "agents", label: "Agents" }
];

/** Apply a backend patch: upserts replace by name, removals drop; sorted by name. */
export function applyPatch(rows: readonly SandboxRow[], patch: SandboxesPatch): SandboxRow[] {
  const byName = new Map(rows.map((r) => [r.name, r] as const));
  for (const name of patch.removed) byName.delete(name);
  for (const row of patch.upserted) byName.set(row.name, row);
  return [...byName.values()].sort((a, b) => a.name.localeCompare(b.name));
}

/** Stopped for the filter and prune: the sandbox is not running any more. */
export function isStopped(row: SandboxRow): boolean {
  return row.state === "stopped" || row.state === "error";
}

export function runningCount(rows: readonly SandboxRow[]): number {
  return rows.filter((r) => r.state === "running").length;
}

export function startingCount(rows: readonly SandboxRow[]): number {
  return rows.filter((r) => r.state === "starting").length;
}

function matchesQuery(row: SandboxRow, query: string): boolean {
  const q = query.trim().toLowerCase();
  if (!q) return true;
  const hay = [row.name, row.image, row.agent ?? "", row.model ?? "", row.project ?? "", row.branch ?? ""];
  for (const [k, v] of Object.entries(row.labels)) hay.push(k, v, `${k}=${v}`);
  return hay.some((h) => h.toLowerCase().includes(q));
}

export function filterRows(rows: readonly SandboxRow[], filter: SandboxFilter, query: string): SandboxRow[] {
  return rows.filter((r) => {
    if (filter === "running" && r.state !== "running") return false;
    if (filter === "stopped" && !isStopped(r)) return false;
    if (filter === "agents" && r.agent === null) return false;
    return matchesQuery(r, query);
  });
}
