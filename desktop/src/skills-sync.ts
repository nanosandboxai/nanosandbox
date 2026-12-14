// Keeps every copy of a sandbox's skills in step (the sandbox panel's
// Skills section and the Sandboxes drawer's Skills tab are separate
// elements): a window event after anything changes what they show.

/** Window event: a sandbox's skills (`sandbox`) or the skill store (`sandbox: null`) changed. */
export const SKILLS_CHANGED_EVENT = "nsb-sandbox-skills-changed";

export interface SkillsChangedDetail {
  /** The sandbox whose picks or files changed; `null`: the store changed (every sandbox may show it). */
  sandbox: string | null;
  /** Who changed it (a copy ignores its own change). */
  origin: unknown;
}

/** Say that `sandbox`'s skills (or, with `null`, the store) changed. */
export function announceSkillsChanged(sandbox: string | null, origin: unknown = null): void {
  window.dispatchEvent(new CustomEvent<SkillsChangedDetail>(SKILLS_CHANGED_EVENT, { detail: { sandbox, origin } }));
}
