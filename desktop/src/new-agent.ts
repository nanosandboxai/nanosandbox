// Pure helpers for the New sandbox sheet (no DOM, no IPC).
import type { AgentOption } from "./ipc/bindings/AgentOption";
import type { NewAgentReq } from "./ipc/bindings/NewAgentReq";
import type { CheckField } from "./ipc/bindings/CheckField";
import type { SandboxRow } from "./ipc/bindings/SandboxRow";
import type { CheckMessage } from "./ipc/bindings/CheckMessage";
import type { EntryPicks } from "./ipc/bindings/EntryPicks";
import type { PickRow } from "./ipc/bindings/PickRow";
import { effectiveIds } from "./entry-picks";
import { isStopped } from "./sandboxes";

/** The agents shown as cards before "All agents" (sketch screen 3). */
export const FEATURED_AGENTS: readonly string[] = ["claude", "codex", "goose", "opencode"];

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

/** The Branch field's placeholder (Git repo). */
export const BRANCH_PLACEHOLDER = "new branch, named automatically";

/** The Name field's placeholder: blank names the sandbox `<agent>-<id>`. */
export function namePlaceholder(agent: string): string {
  return `automatic (${agent}-…)`;
}

/** Timeout units (the request takes seconds). */
export type TimeoutUnit = "seconds" | "minutes" | "hours";
export const UNIT_SECS: Readonly<Record<TimeoutUnit, number>> = { seconds: 1, minutes: 60, hours: 3600 };

/** The timeout field and unit for `secs` (null: no timeout, shown blank in minutes): the largest unit it is a whole number of. */
export function timeoutFromSecs(secs: number | null): { text: string; unit: TimeoutUnit } {
  if (secs === null) return { text: "", unit: "minutes" };
  if (secs % 3600 === 0) return { text: String(secs / 3600), unit: "hours" };
  if (secs % 60 === 0) return { text: String(secs / 60), unit: "minutes" };
  return { text: String(secs), unit: "seconds" };
}

/** Seconds for the timeout field's text in `unit` (blank: null = no timeout). The text passed its rule (whole seconds). */
export function timeoutToSecs(text: string, unit: TimeoutUnit): number | null {
  return text.trim() === "" ? null : Math.round(Number(text) * UNIT_SECS[unit]);
}

/** The unit select's options. */
export function timeoutUnits(): { value: TimeoutUnit; label: string }[] {
  return [
    { value: "seconds", label: "seconds" },
    { value: "minutes", label: "minutes" },
    { value: "hours", label: "hours" }
  ];
}

/**
 * The timeout field's text in unit `to` for the same time, when it converts
 * exactly (at most 3 decimals: 90 seconds → "1.5" minutes); null when it does
 * not (7 seconds in hours): the number is then kept and the unit change is
 * what changes the timeout. Blank stays blank.
 */
export function convertTimeout(text: string, from: TimeoutUnit, to: TimeoutUnit): string | null {
  if (text.trim() === "") return "";
  const secs = Number(text) * UNIT_SECS[from];
  const v = Math.round((secs / UNIT_SECS[to]) * 1000) / 1000;
  return Math.abs(v * UNIT_SECS[to] - secs) < 1e-6 ? String(v) : null;
}

/**
 * What the form holds that the `/add` line can't say (it has no flag for
 * it): a size other than the agent's own, and picked or left-out
 * store entries, skills, MCP servers or artifacts. Empty when the line is the whole request.
 */
export function addLineLeavesOut(req: NewAgentReq, agent: AgentOption | undefined): string[] {
  const out: string[] = [];
  const other = (mine: number | null, own: number) => mine !== null && mine !== own;
  if (agent && (other(req.cpus, agent.cpus) || other(req.memory_mb, agent.memory_mb))) out.push("size");
  if (req.picks.picked.length > 0 || req.picks.excluded.length > 0) out.push("secrets & variables picked here");
  if (req.skills.picked.length > 0 || req.skills.excluded.length > 0) out.push("skills picked here");
  if (req.mcp.picked.length > 0 || req.mcp.excluded.length > 0) out.push("MCP servers picked here");
  if (req.artifacts.picked.length > 0 || req.artifacts.excluded.length > 0 || req.artifacts.files.length > 0) out.push("artifacts picked here");
  return out;
}

/** The note under the `/add` line naming what it leaves out ("" when nothing). */
export function addLineNote(parts: readonly string[]): string {
  return parts.length === 0 ? "" : `Not in the /add line (no flag for it): ${parts.join(", ")}`;
}

/** A request for `agent` with every option at its default. */
export function emptyRequest(agent: string): NewAgentReq {
  return {
    agent,
    model: null,
    project: null,
    project_mode: "folder",
    branch: null,
    name: null,
    headless_prompt: null,
    cpus: null,
    memory_mb: null,
    timeout_secs: null,
    permissions: null,
    use_env: [],
    env_file: null,
    picks: { picked: [], excluded: [] },
    skills: { picked: [], excluded: [] },
    mcp: { picked: [], excluded: [] },
    artifacts: { picked: [], excluded: [], files: [] },
    image: null,
    tag: null,
    run_as_root: false,
    // The project's home, or a copy of it while another sandbox uses it.
    home_volume: "copy"
  };
}

/** Card subtitle: provider, then `oauth set` / `key set` when a credential is configured. */
export function agentSubtitle(a: AgentOption): string {
  const provider = a.provider ?? "multi-provider";
  const configured = a.providers.filter((p) => p.configured).map((p) => p.key);
  if (configured.some((k) => k.includes("OAUTH"))) return `${provider} · oauth set`;
  if (configured.length > 0) return `${provider} · key set`;
  return provider;
}

/** The cards to show: the featured four (in that order), or every agent. */
export function visibleAgents(catalog: readonly AgentOption[], all: boolean): AgentOption[] {
  if (all) return [...catalog];
  const featured = FEATURED_AGENTS.map((n) => catalog.find((a) => a.name === n)).filter(
    (a): a is AgentOption => a !== undefined
  );
  return featured.length > 0 ? featured : catalog.slice(0, 4);
}

/** Blank → null, else trimmed. */
export function optional(text: string): string | null {
  const t = text.trim();
  return t === "" ? null : t;
}

/**
 * Whether the sheet's project is a git repository, from its status
 * (`project_status`: `git, clean`, `git, 3 changed`, `2 repos`, `no git`);
 * null while unknown (no project, not loaded, not found).
 */
export function projectIsGit(info: string | null): boolean | null {
  if (info === null || info === "not found") return null;
  return info !== "no git";
}

/** Under Project when there is none. */
export const NO_PROJECT_HELP = "It works in a new folder of its own, which Nanosandbox keeps on this computer. You find it under Uncategorized.";

/** Project as, for a git repository. */
export function projectModes(): { value: string; label: string }[] {
  return [
    { value: "folder", label: "Folder" },
    { value: "git", label: "Git repo" }
  ];
}

/** The Project choice: none, then the known folders by name (with where they are, when two share it). */
export function projectOptions(paths: readonly string[], chosen: string | null): { value: string; label: string; meta?: string }[] {
  const all = [...new Set(chosen === null ? paths : [chosen, ...paths])];
  const names = all.map(projectName);
  const twice = (name: string) => names.filter((n) => n === name).length > 1;
  return [{ value: "", label: "No project" }, ...all.map((value, i) => ({ value, label: names[i], ...(twice(names[i]) ? { meta: value } : {}) }))];
}

/** The sandboxes that run in the folder `project` itself (one with a branch has a clone). */
export function workingIn(rows: readonly SandboxRow[], project: string | null): string[] {
  return rows.filter((r) => r.project === project && project !== null && !r.branch && !isStopped(r)).map((r) => r.name);
}

/** What Folder means, and who else changes the same files. `git`: a clone can be had instead. */
export function folderHelp(others: readonly string[], git: boolean): string {
  if (others.length === 0) return "The agent changes the files in this folder directly.";
  const who = others.length === 1 ? `${others[0]} works` : `${others.length} sandboxes work`;
  return `${who} in this folder too, and they all change the same files.${git ? " Pick Git repo to give this one its own copy." : ""}`;
}

/** The last path part of a project folder (its name in the New sandbox sheet). */
export function projectName(project: string): string {
  const parts = project.split(/[\\/]/).filter((p) => p !== "");
  return parts[parts.length - 1] ?? project;
}

/** The line under Project when the pickers start as the project's last sandbox had them. */
export function setupHelp(name: string): string {
  return `Skills, MCP servers, secrets and variables start as in your last sandbox in ${name}.`;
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
