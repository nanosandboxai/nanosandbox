// Pure helpers for the Import sandbox.yml sheet (src/components/nsb-import-sheet.ts).
import type { ImportAction } from "./ipc/bindings/ImportAction";
import type { ImportEntry } from "./ipc/bindings/ImportEntry";
import type { ImportOutcome } from "./ipc/bindings/ImportOutcome";
import type { ImportResult } from "./ipc/bindings/ImportResult";
import type { NotifyOptions } from "./notices";

/** Whether a dropped / picked path is a manifest the import accepts. */
export function isManifestPath(path: string): boolean {
  return /\.ya?ml$/i.test(path);
}

/** The action chip's text: what Apply does to the entry (`existing`: a sandbox of that name). */
export function actionLabel(action: ImportAction, existing: ImportEntry["existing"] = null): string {
  switch (action) {
    case "create":
      return "create";
    case "recreate":
      return existing === "running" ? "recreate — stops the running sandbox" : "recreate";
    case "start":
      return "start";
    case "unchanged":
      return "skip · unchanged";
  }
}

/**
 * Whether an entry is ticked: never when invalid; else the user's explicit
 * choice; else every entry except a `recreate` (which stops and replaces an
 * existing sandbox, so it is never pre-selected).
 */
export function isSelected(e: ImportEntry, choice: Record<string, boolean>): boolean {
  if (e.error !== null) return false;
  return choice[e.name] ?? e.action !== "recreate";
}

/** The result chip's text after Apply. */
export function outcomeLabel(outcome: ImportOutcome): string {
  return outcome === "unchanged" ? "skipped · unchanged" : outcome;
}

/**
 * The one notification for the skills an import's sandboxes did not get
 * (`sandbox.yml` names the store and the catalogs don't have, or that could
 * not be fetched); `null` when every name was found.
 */
export function skillsNotice(results: ImportResult[]): NotifyOptions | null {
  const lines = results.flatMap((r) => r.skill_problems.map((p) => `${r.name}: ${p}`));
  if (lines.length === 0) return null;
  return {
    tone: "warning",
    title: lines.length === 1 ? "1 skill was not added" : `${lines.length} skills were not added`,
    detail: lines.join("\n"),
    source: "import"
  };
}

/** `2 created · 1 skipped · 1 failed` (outcomes in a fixed order). */
export function resultSummary(results: ImportResult[]): string {
  const order: [ImportOutcome, string][] = [
    ["created", "created"],
    ["recreated", "recreated"],
    ["started", "started"],
    ["unchanged", "skipped"],
    ["failed", "failed"]
  ];
  return order
    .map(([o, word]) => [results.filter((r) => r.outcome === o).length, word] as const)
    .filter(([n]) => n > 0)
    .map(([n, word]) => `${n} ${word}`)
    .join(" · ");
}

/** `agent · model` (or the image for a plain sandbox). */
export function entryTitle(e: ImportEntry): string {
  if (e.agent) return [e.agent, e.model].filter(Boolean).join(" · ");
  return e.image ?? "";
}

/** `4 vCPU · 8 GB` (memory in whole or half GB). */
export function entryResources(e: ImportEntry): string | null {
  if (e.cpus === null || e.memory_mb === null) return null;
  const gb = Math.round((e.memory_mb / 1024) * 10) / 10;
  return `${e.cpus} vCPU · ${gb} GB`;
}

/** `2 MCP · 3 skills` (parts that are zero left out). */
export function entryExtras(e: ImportEntry): string | null {
  const parts = [e.mcp > 0 ? `${e.mcp} MCP` : null, e.skills > 0 ? `${e.skills} skill${e.skills === 1 ? "" : "s"}` : null].filter(
    (p): p is string => p !== null
  );
  return parts.length > 0 ? parts.join(" · ") : null;
}

/** How the agent runs: an `interactive` TTY, `auto` (headless prompt), or neither. */
export function entryMode(e: ImportEntry): string | null {
  if (e.auto_mode) return "auto";
  if (e.interactive) return "interactive";
  return null;
}

/** `s` as one shell word (single-quoted unless it is plain). */
export function shellQuote(s: string): string {
  return /^[\w@%+=:,./-]+$/.test(s) ? s : `'${s.replace(/'/g, "'\\''")}'`;
}

/**
 * The equivalent `nanosb apply` line, or null when the selection has none
 * (`--sandbox` takes one name: a partial selection of several has no line).
 */
export function applyCommand(file: string, force: boolean, selected: string[], all: string[]): string | null {
  const parts = ["nanosb", "apply", "-f", shellQuote(file)];
  if (force) parts.push("--force");
  if (selected.length !== all.length) {
    if (selected.length !== 1) return null;
    parts.push("--sandbox", selected[0]);
  }
  return parts.join(" ");
}
