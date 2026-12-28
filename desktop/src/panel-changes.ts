import { count } from "./bulk";
import { MCP_SAVED_FOR_NEXT_START, mcpRestartTitle } from "./mcp-picks";
import { SAVED_FOR_NEXT_START, restartTitle } from "./skill-picks";

/**
 * The sandbox panel's shared changes bar (sketch 3f–3h): what the Skills
 * and MCP servers sections hold and have not applied yet, as one line above
 * the panel's actions. Each section reports a {@link SectionPending}
 * (`nsb-sandbox-skills` / `nsb-sandbox-mcp` with `shared-bar`, event
 * `nsb-pending`); the panel shows {@link changesBar} of the two.
 */

/** The sections the bar counts. */
export type SectionKind = "skills" | "mcp";

/** What one section holds that is not applied (its `nsb-pending` detail). */
export interface SectionPending {
  kind: SectionKind;
  /** The sandbox it is for. */
  sandbox: string;
  /** "N changes not applied": ticks staged here plus store edits since it was applied. */
  count: number;
  /** The ticks not saved yet (Discard puts them back). */
  staged: number;
  /** Applied while the sandbox ran, not restarted since. */
  restartPending: boolean;
  /** An Apply or restart runs in it. */
  busy: boolean;
}

/** A section with nothing to report. */
export function noPending(kind: SectionKind, sandbox = ""): SectionPending {
  return { kind, sandbox, count: 0, staged: 0, restartPending: false, busy: false };
}

/** The bar's state. */
export interface ChangesBar {
  /** Nothing to show, changes not applied, or applied but not loaded yet. */
  state: "none" | "unapplied" | "restart";
  /** Changes not applied across both sections. */
  count: number;
  /** "2 skills, 1 MCP server": what the count is made of. */
  detail: string;
  /** Some ticks are staged (Discard is on). */
  canDiscard: boolean;
  /** A section is applying or restarting. */
  busy: boolean;
}

const NOUNS: Record<SectionKind, [string, string]> = {
  skills: ["skill", "skills"],
  mcp: ["MCP server", "MCP servers"]
};

/** The bar for the two sections' reports (only those for `sandbox` count). */
export function changesBar(sandbox: string, sections: readonly SectionPending[]): ChangesBar {
  const mine = sections.filter((s) => s.sandbox === sandbox);
  const total = mine.reduce((n, s) => n + s.count, 0);
  const detail = mine
    .filter((s) => s.count > 0)
    .map((s) => count(s.count, NOUNS[s.kind]))
    .join(", ");
  const busy = mine.some((s) => s.busy);
  const canDiscard = mine.some((s) => s.staged > 0);
  if (total > 0) return { state: "unapplied", count: total, detail, canDiscard, busy };
  if (mine.some((s) => s.restartPending)) return { state: "restart", count: 0, detail: "", canDiscard: false, busy };
  return { state: "none", count: 0, detail: "", canDiscard: false, busy };
}

/** What one Apply wrote, per section (changes each applied). */
export type Applied = Partial<Record<SectionKind, number>>;

/** The one restart dialog after Apply: names the section when only one applied. */
export function changesRestartTitle(sandbox: string, applied: Applied): string {
  const skills = applied.skills ?? 0;
  const mcp = applied.mcp ?? 0;
  if (mcp === 0) return restartTitle(sandbox, skills);
  if (skills === 0) return mcpRestartTitle(sandbox, mcp);
  return `Restart ${sandbox} to load ${count(skills + mcp, ["change", "changes"])}?`;
}

/** The notification after Apply on a stopped sandbox. */
export function savedTitle(applied: Applied): string {
  const skills = (applied.skills ?? 0) > 0;
  const mcp = (applied.mcp ?? 0) > 0;
  if (skills && mcp) return "Skills and MCP servers saved — loads on next start";
  return mcp ? MCP_SAVED_FOR_NEXT_START : SAVED_FOR_NEXT_START;
}
