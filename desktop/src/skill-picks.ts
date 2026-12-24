// What a sandbox uses from the Skills store, for the skill picker's instant
// feedback and the Apply bar. A mirror of the Rust `skill_store::effective`
// (desktop/src-tauri/src/skill_store.rs), which stays authoritative: a
// sandbox's saved picks come back from Rust (`sandbox_skills_get`). Pure:
// no DOM, no IPC.
import { count } from "./bulk";
import type { EntryPicks } from "./ipc/bindings/EntryPicks";
import type { SandboxSkillsView } from "./ipc/bindings/SandboxSkillsView";
import type { SkillEntry } from "./ipc/bindings/SkillEntry";

/** No picks: every default skill, nothing else. */
export const NO_SKILL_PICKS: EntryPicks = { picked: [], excluded: [] };

/** The restart dialog's body (Apply on a running sandbox). */
export const RESTART_BODY = "The agent restarts and continues your last conversation. Text typed in the terminal and not sent is lost.";

/** Apply on a stopped sandbox: the notification. */
export const SAVED_FOR_NEXT_START = "Skills saved — loads on next start";

/** Applied while it ran, not restarted since. */
export const RESTART_TO_LOAD = "Restart to load changes";

/** An agent with no skill files (the oh-my agents). */
export const UNSUPPORTED_AGENT = "This agent can't use skills yet";

/** A sandbox the app did not create: its skill files are read-only. */
export const SET_BY_SANDBOX_YML = "Set by sandbox.yml";
/** A store skill named like one of the sandbox's own skill files: Apply would overwrite that file. */
export const SKILL_NAME_TAKEN = "Its name is set by sandbox.yml: rename it in the store to use it here.";

/** An Add sheet's row (sandbox mode) for an item the sandbox has already: no tick. */
export const IN_THIS_SANDBOX = "In this sandbox";
/** An Add sheet's row (sandbox mode) whose name the sandbox's sandbox.yml uses: no tick. */
export const NAME_SET_BY_YML = "Name set by sandbox.yml";

/** What the pick rules read of a store entry (a skill, or an MCP server: `mcp-picks.ts`). */
export type PickEntry = Pick<SkillEntry, "id" | "default">;

/** The ids a sandbox with `picks` uses: the picked, and every default it does not exclude. */
export function effectiveSkillIds(skills: readonly PickEntry[], picks: EntryPicks): Set<string> {
  return new Set(skills.filter((s) => picks.picked.includes(s.id) || (s.default && !picks.excluded.includes(s.id))).map((s) => s.id));
}

/**
 * Tick (`on`) or untick skill `id`. A default is ticked by taking it out of
 * `excluded` and unticked by putting it there (and dropping a pick of it);
 * any other skill goes in or out of `picked`. Unknown ids change nothing.
 */
export function tickSkill(skills: readonly PickEntry[], picks: EntryPicks, id: string, on: boolean): EntryPicks {
  const s = skills.find((x) => x.id === id);
  if (!s) return picks;
  const picked = picks.picked.filter((p) => p !== id);
  const excluded = picks.excluded.filter((x) => x !== id);
  if (on) return s.default ? { picked, excluded } : { picked: [...picked, id], excluded };
  return s.default ? { picked, excluded: [...excluded, id] } : { picked, excluded };
}

/** The skills `staged` ticks differently from `saved` (ids). */
export function stagedIds(skills: readonly PickEntry[], saved: EntryPicks, staged: EntryPicks): string[] {
  const a = effectiveSkillIds(skills, saved);
  const b = effectiveSkillIds(skills, staged);
  return skills.filter((s) => a.has(s.id) !== b.has(s.id)).map((s) => s.id);
}

/** How many skills `staged` ticks differently from `saved`. */
export function stagedChanges(skills: readonly SkillEntry[], saved: EntryPicks, staged: EntryPicks): number {
  return stagedIds(skills, saved, staged).length;
}

/**
 * The Apply bar: shown for staged ticks or skills changed since they were
 * applied (`pending_ids`: a store edit, or picks saved but not applied);
 * each skill counts once.
 */
export interface ApplyBar {
  show: boolean;
  /** "N changes not applied": the distinct skills staged or pending. */
  count: number;
  /** The ticks not saved yet (Discard puts them back). */
  staged: number;
}

export function applyBar(view: SandboxSkillsView, skills: readonly SkillEntry[], staged: EntryPicks): ApplyBar {
  const ids = stagedIds(skills, view.picks, staged);
  const total = new Set([...ids, ...view.pending_ids]).size;
  return { show: total > 0, count: total, staged: ids.length };
}

/** "2 changes not applied". */
export function unappliedText(n: number): string {
  return `${count(n, ["change", "changes"])} not applied`;
}

/** The restart dialog's title: "Restart claude-a3f9c1 to load 2 skill changes?". */
export function restartTitle(sandbox: string, n: number): string {
  return `Restart ${sandbox} to load ${count(n, ["skill change", "skill changes"])}?`;
}

/** Whether `agent` gets skill files (the oh-my agents don't; Rust's `Target::supported`). */
export function skillsSupported(agent: string): boolean {
  return !agent.startsWith("oh-my-");
}
