// Pure helpers for the New sandbox sheet (no DOM, no IPC).
import type { AgentOption } from "./ipc/bindings/AgentOption";
import type { NewAgentReq } from "./ipc/bindings/NewAgentReq";
import type { CheckField } from "./ipc/bindings/CheckField";
import type { CredentialKey } from "./ipc/bindings/CredentialKey";
import type { CredentialSource } from "./ipc/bindings/CredentialSource";
import type { CredentialStatus } from "./ipc/bindings/CredentialStatus";
import type { HomeCheck } from "./ipc/bindings/HomeCheck";
import type { CheckMessage } from "./ipc/bindings/CheckMessage";
import type { EntryPicks } from "./ipc/bindings/EntryPicks";
import type { PickRow } from "./ipc/bindings/PickRow";
import { effectiveIds } from "./entry-picks";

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

/**
 * Help under Permissions. A headless run has no one to answer, so the
 * runtime always allows everything there (`Permissions::effective`): said
 * instead of the level's own help.
 */
export function permissionHelp(value: string | null, headless: boolean): string {
  if (headless) return "Headless runs always allow everything: no one is there to answer.";
  return PERMISSION_TEXT[value ?? "default"]?.help ?? "";
}

/** Help under Mode in Headless. */
export const HEADLESS_HELP = "Runs the prompt with no terminal. It needs a provider key (there is no sign-in), and its output shows in the pane as a read-only log.";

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

/** The Resources group's one line while it is closed: "2 vCPU · 4 GB · no timeout". */
export function resourcesSummary(cpus: string, memoryGb: string, timeout: string, unit: TimeoutUnit): string {
  const t = timeout.trim() === "" ? "no timeout" : `${timeout} ${timeout === "1" ? unit.slice(0, -1) : unit}`;
  return `${cpus} vCPU · ${memoryGb} GB · ${t}`;
}

/**
 * What the form holds that the `/add` line can't say (it has no flag for
 * it): vCPUs or memory other than the agent's own, and picked or left-out
 * store entries, skills, MCP servers or artifacts, and the home chosen when the project's
 * is in use. Empty when the line is the whole request.
 */
export function addLineLeavesOut(req: NewAgentReq, agent: AgentOption | undefined): string[] {
  const out: string[] = [];
  if (agent && req.cpus !== null && req.cpus !== agent.cpus) out.push("vCPUs");
  if (agent && req.memory_mb !== null && req.memory_mb !== agent.memory_mb) out.push("memory");
  if (req.picks.picked.length > 0 || req.picks.excluded.length > 0) out.push("secrets & variables picked here");
  if (req.skills.picked.length > 0 || req.skills.excluded.length > 0) out.push("skills picked here");
  if (req.mcp.picked.length > 0 || req.mcp.excluded.length > 0) out.push("MCP servers picked here");
  if (req.artifacts.picked.length > 0 || req.artifacts.excluded.length > 0 || req.artifacts.files.length > 0) out.push("artifacts picked here");
  if (req.home_volume !== "auto") out.push("the home");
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
    project_mode: "git",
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
    home_volume: "auto"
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

/** Start with: a project, or nothing. */
export const STARTS = [
  { value: "project", label: "Project" },
  { value: "empty", label: "Empty sandbox" }
];
export const EMPTY_HELP = "No folder and no repository: the agent starts in an empty sandbox. What it makes there is gone when the sandbox is deleted, unless you save it first.";

/** The Project as segments: Git repo (off for a folder with no git repository) | Folder. */
export function projectModes(git: boolean | null): { value: string; label: string; disabled?: boolean }[] {
  return [
    { value: "git", label: "Git repo", disabled: git === false },
    { value: "folder", label: "Folder" }
  ];
}

/** Help under Project as in Folder mode. */
/** The last path part of a project folder (its name in the New sandbox sheet). */
export function projectName(project: string): string {
  const parts = project.split(/[\\/]/).filter((p) => p !== "");
  return parts[parts.length - 1] ?? project;
}

/** What to do about a home that another sandbox uses. */
export type HomeAnswer = "copy" | "off";

export const HOME_ANSWERS: { value: HomeAnswer; label: string }[] = [
  { value: "copy", label: "Use a copy" },
  { value: "off", label: "Start empty" }
];

/** Who uses the home of `project`, in a sentence. */
export function homeInUse(project: string, by: string | null): string {
  return `${by ?? "Another sandbox"} is using the home of ${project}. Only one sandbox can use it at a time.`;
}

/** What `answer` means for the new sandbox. */
export function homeAnswerHelp(answer: HomeAnswer): string {
  return answer === "copy"
    ? "The copy has the same files. What changes there stays in the copy."
    : "The home starts empty and is removed with the sandbox.";
}

/** The line about the project's home ("" when there is nothing to say): its files are there again. */
export function homeKept(home: HomeCheck | undefined): string {
  return home && !home.in_use ? "Its home still has the files and tools of your last sandbox there." : "";
}

/** The line under Project when the pickers start as the project's last sandbox had them. */
export function setupHelp(name: string): string {
  return `Skills, MCP servers, secrets and variables start as in your last sandbox in ${name}.`;
}

export const FOLDER_HELP = "The agent edits files in this folder directly. Nothing is copied, and there is no branch to review.";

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

/**
 * The Credentials row, from what Rust resolved for the agent, its model and
 * the mode (`agent_check`'s `credentials`): `checking` while a check for the
 * current agent / model / mode is on its way, `missing` when Create would
 * refuse (it wins over everything, and names an unreadable secret store
 * too), `none` when the model takes no key, `found` (the keys found, with
 * where from), `store` when no key is found and the secret store can't be
 * read, `sign-in` (none, and the agent signs in inside its terminal),
 * `unknown` when the check gave no answer (Create checks again).
 */
export type CredentialState =
  | { kind: "checking" }
  | { kind: "store"; problem: string }
  | { kind: "missing"; keys: string[]; store: string | null }
  | { kind: "none" }
  | { kind: "found"; keys: CredentialKey[] }
  | { kind: "sign-in" }
  | { kind: "unknown" };

export function credentialState(status: CredentialStatus | undefined, checking: boolean): CredentialState {
  if (checking) return { kind: "checking" };
  if (!status) return { kind: "unknown" };
  if (status.missing !== null) return { kind: "missing", keys: status.keys.map((k) => k.key), store: status.store_problem };
  if (status.keys.length === 0) return { kind: "none" };
  const found = status.keys.filter((k) => k.source !== null);
  if (found.length > 0) return { kind: "found", keys: found };
  // No key found: an unreadable store may be why.
  if (status.store_problem) return { kind: "store", problem: status.store_problem };
  return status.sign_in ? { kind: "sign-in" } : { kind: "unknown" };
}

/** Where a found key comes from, as the Credentials row says it. */
export const SOURCE_TEXT: Readonly<Record<CredentialSource, string>> = {
  environment: "from this computer's environment",
  login_shell: "from your login shell",
  stored: "saved in the app (Settings → Provider keys)",
  sandbox: "from this sandbox's variables or env file",
  default: "from a default on the Secrets / Environment page"
};

/** The core's pre-Create check messages for one part of the sheet, joined ("" when none). */
export function checkText(list: readonly CheckMessage[], field: CheckField): string {
  return list
    .filter((m) => m.field === field)
    .map((m) => m.message)
    .join(" ");
}
