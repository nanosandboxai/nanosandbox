// Pure helpers for the New sandbox sheet (no DOM, no IPC).
import type { NewAgentReq } from "./ipc/bindings/NewAgentReq";
import type { CheckField } from "./ipc/bindings/CheckField";
import type { SandboxRow } from "./ipc/bindings/SandboxRow";
import type { CheckMessage } from "./ipc/bindings/CheckMessage";
import type { EntryPicks } from "./ipc/bindings/EntryPicks";
import type { PickRow } from "./ipc/bindings/PickRow";
import { effectiveIds } from "./entry-picks";
import type { SelectOption } from "@nanosandbox/ui/select";
import { isMac } from "./keymap";
import type { Project } from "./projects";
import { isStopped } from "./sandboxes";

/** Permission levels `/add --permissions` accepts. */
export const PERMISSIONS: readonly string[] = ["default", "accept-edits", "allow-all"];

/** Permissions in plain words: the label the select shows and one line of help for it. */
export const PERMISSION_TEXT: Readonly<Record<string, { label: string; help: string }>> = {
  default: { label: "Ask first", help: "The agent asks before it edits files or runs commands." },
  "accept-edits": { label: "Accept edits", help: "File edits go ahead without asking; commands still ask." },
  "allow-all": { label: "Allow everything", help: "Edits and commands run without asking. The sandbox keeps them off your computer." }
};

/** The Permissions select's options (value = the `/add --permissions` id). */
export function permissionOptions(): { value: string; label: string }[] {
  return PERMISSIONS.map((p) => ({ value: p, label: PERMISSION_TEXT[p]?.label ?? p }));
}

/** Help under Permissions. */
export function permissionHelp(value: string | null): string {
  return PERMISSION_TEXT[value ?? "default"]?.help ?? "";
}

/** Help under Mode, in the web app's words. A run with no one there always allows everything (`Permissions::effective`). */
export const INTERACTIVE_HELP = "You talk with the agent in its terminal and tell it there what to do.";
export const NON_INTERACTIVE_HELP = "The agent does one task by itself. Nobody is asked, so its edits and commands all run. It needs a provider key.";

/** The placeholders of the branch and the name, in the web app's words. */
export const BRANCH_PLACEHOLDER = "agent/fix-login";
export const NAME_PLACEHOLDER = "optional, like api-refactor";

/** The agent of a sandbox from any other image. */
export const CUSTOM = "custom";
export const IMAGE_PLACEHOLDER = "ghcr.io/myorg/my-agent:latest";

/** Keep the files?: whether the next sandbox of the project or folder goes on with what this one leaves. */
export const KEEP_OPTIONS = [
  { value: "no", label: "No" },
  { value: "yes", label: "Yes, for the next sandbox" }
];
/** Agents whose conversations are never in a volume (`Conversations::Outside` in `sandbox::deploy::agent_files`). */
export const LOSES_CONVERSATIONS: readonly string[] = ["opencode", "crush", "aider"];
export function keepHelp(keep: boolean, agent: string): string {
  if (keep && LOSES_CONVERSATIONS.includes(agent)) return "Tools stay in a volume, for the next sandbox. The conversations of this agent don't.";
  return keep ? "Tools and conversations stay in a volume. The next sandbox can go on with them." : "It starts clean, and its tools and conversations are deleted with the sandbox.";
}

/** The Model choices that are no model. */
export const AGENT_DEFAULT = "default";
export const OTHER_MODEL = "own";

/** The Model choice: the agent's default, another one by its name, then the ones that are known for the agent. */
export function modelOptions(models: readonly string[]): { value: string; label: string }[] {
  return [{ value: AGENT_DEFAULT, label: "The agent's default" }, { value: OTHER_MODEL, label: "Another model" }, ...models.map((m) => ({ value: m, label: m }))];
}

/** The Lands after choices that are no time. */
export const LANDS_NEVER = "never";
export const LANDS_OWN = "own";
const LANDS: readonly { secs: number; label: string }[] = [
  { secs: 1800, label: "30 min" },
  { secs: 3600, label: "1 h" },
  { secs: 7200, label: "2 h" },
  { secs: 14_400, label: "4 h" },
  { secs: 28_800, label: "8 h" }
];

/** Lands after: no limit (only on this computer), the web app's times, and an own one. */
export function landsOptions(): { value: string; label: string }[] {
  return [{ value: LANDS_NEVER, label: "No limit" }, ...LANDS.map((t) => ({ value: String(t.secs), label: t.label })), { value: LANDS_OWN, label: "Own time" }];
}

/** The choice of `secs` (null: no limit). */
export function landsValue(secs: number | null): string {
  if (secs === null) return LANDS_NEVER;
  return LANDS.some((t) => t.secs === secs) ? String(secs) : LANDS_OWN;
}

/** The seconds of a choice but the own time; null: no limit. */
export function landsAfter(value: string): number | null {
  return LANDS.find((t) => String(t.secs) === value)?.secs ?? null;
}

/** Whole hours and the minutes left of `secs`, as typed. */
export function timeParts(secs: number | null): { hours: string; minutes: string } {
  const all = secs ?? 0;
  return { hours: String(Math.floor(all / 3600)), minutes: String(Math.round(((all % 3600) / 60) * 100) / 100) };
}

/** The seconds of a typed time, or null when it is none. */
export function ownTime({ hours, minutes }: { hours: string; minutes: string }): number | null {
  if (hours.trim() === "" && minutes.trim() === "") return null;
  const secs = Math.round((Number(hours || "0") * 60 + Number(minutes || "0")) * 60);
  return Number.isFinite(secs) && secs > 0 ? secs : null;
}

/** A request for `agent` with every option at its default. */
export function emptyRequest(agent: string): NewAgentReq {
  return {
    agent,
    model: null,
    project: null,
    project_mode: "folder",
    sources: null,
    branch: null,
    name: null,
    headless_prompt: null,
    cpus: null,
    memory_mb: null,
    timeout_secs: null,
    permissions: null,
    use_env: [],
    env_file: null,
    own_env: [],
    picks: { picked: [], excluded: [] },
    skills: { picked: [], excluded: [] },
    mcp: { picked: [], excluded: [] },
    artifacts: { picked: [], excluded: [], files: [] },
    image: null,
    tag: null,
    run_as_root: false,
    // The project's home, or a copy of it while another sandbox uses it.
    home_volume: "copy",
    home_name: null,
    home_other: null,
    extra_volumes: []
  };
}

/** Blank → null, else trimmed. */
export function optional(text: string): string | null {
  const t = text.trim();
  return t === "" ? null : t;
}

/** What the sandbox starts with. */
export const WORKS_WITH: { value: string; label: string }[] = [
  { value: "folders", label: "Folders" },
  { value: "repositories", label: "Git repositories" }
];

/** The project list's last choice, which is no path. */
export const NEW_PROJECT = "new";

/** The Project choice: none, the projects by name, and a new one. With `places` they stand under where they run. */
export function projectOptions(projects: readonly Pick<Project, "id" | "name" | "away">[], places = false): SelectOption[] {
  const none = { value: "", label: "No project" };
  const more = { value: NEW_PROJECT, label: "New project" };
  const option = (p: (typeof projects)[number]) => ({ value: p.id, label: p.name });
  if (!places && !projects.some((p) => p.away)) return [none, ...projects.map(option), more];
  const here = projects.filter((p) => !p.away).map((p) => ({ ...option(p), group: isMac() ? "On this Mac" : "On this computer" }));
  const names = [...new Set(projects.flatMap((p) => (p.away ? [p.away.name] : [])))];
  const there = names.flatMap((name) => projects.filter((p) => p.away?.name === name).map((p) => ({ ...option(p), group: `In ${name}`, disabled: p.away?.off != null })));
  return [none, more, ...here, ...there];
}

/** The sandboxes that work in the folder `path` itself (one with a branch has a clone). */
export function workingIn(rows: readonly SandboxRow[], path: string): string[] {
  return rows.filter((r) => (r.project === path || r.folders.includes(path)) && !r.branch && !isStopped(r)).map((r) => r.name);
}

/** Who else changes the files of the folder `name`. */
export function folderHelp(name: string, others: readonly string[]): string {
  const who = others.length === 1 ? `${others[0]} works` : `${others.length} sandboxes work`;
  return `${who} in ${name} too, and they all change the same files.`;
}

/**
 * Why `--use-env` keys the app can't find refuse Create: the Rust
 * `new_agent::missing_keys_message`, word for word ("" when none).
 */
export function missingKeysMessage(keys: readonly string[]): string {
  return keys.length === 0 ? "" : `environment key(s) not found in the app's environment, login shell or secret store: ${keys.join(", ")}`;
}

/**
 * Why a used Secret entry with no stored value refuses Create: the Rust
 * `entry_store::layers` message for the first one ("" when none).
 */
export function missingSecretMessage(rows: readonly PickRow[], picks: EntryPicks): string {
  const used = effectiveIds(rows, picks);
  const gone = rows.find((r) => r.kind === "secret" && r.missing && used.has(r.id));
  return gone ? `${gone.name} has no value in the secret store — set it again on the Secrets page` : "";
}

/**
 * `picks` without ids the stores no longer have (the sheet re-reads the
 * stores when it opens, so a prefilled pick of a deleted entry is not sent).
 */
export function knownPicks(rows: readonly PickRow[], picks: EntryPicks): EntryPicks {
  const known = (id: string) => rows.some((r) => r.id === id);
  return { picked: picks.picked.filter(known), excluded: picks.excluded.filter(known) };
}

/** The note under the picker when prefilled picks of deleted entries were removed. */
export function droppedPicksNote(n: number): string {
  return n === 1 ? "1 picked entry no longer exists and was removed" : `${n} picked entries no longer exist and were removed`;
}

/** The core's pre-Create check messages for one part of the sheet, joined ("" when none). */
export function checkText(list: readonly CheckMessage[], field: CheckField): string {
  return list
    .filter((m) => m.field === field)
    .map((m) => m.message)
    .join(" ");
}
