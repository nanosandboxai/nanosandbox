// Pure helpers for the New sandbox sheet (no DOM, no IPC).
import type { AgentOption } from "./ipc/bindings/AgentOption";
import type { NewAgentReq } from "./ipc/bindings/NewAgentReq";

/** The agents shown as cards before "All agents" (sketch screen 3). */
export const FEATURED_AGENTS: readonly string[] = ["claude", "codex", "goose", "opencode"];

/** Permission levels `/add --permissions` accepts. */
export const PERMISSIONS: readonly string[] = ["default", "accept-edits", "allow-all"];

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
    env: [],
    image: null,
    tag: null,
    run_as_root: false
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

/** `2048` MiB → `"2"` (GB shown in the Resources field). */
export function mbToGb(mb: number): string {
  const gb = mb / 1024;
  return Number.isInteger(gb) ? String(gb) : gb.toFixed(1);
}

/** `"2.5"` GB → `2560` MiB; blank or invalid → null. */
export function gbToMb(text: string): number | null {
  const gb = Number(text.trim());
  if (text.trim() === "" || !Number.isFinite(gb) || gb <= 0) return null;
  return Math.round(gb * 1024);
}

/** A positive integer from a text field, or null. */
export function positiveInt(text: string): number | null {
  const n = Number(text.trim());
  return text.trim() !== "" && Number.isInteger(n) && n > 0 ? n : null;
}

/** An environment key name (what `--use-env` takes): `GITHUB_TOKEN`. */
export function isEnvKey(text: string): boolean {
  return /^[A-Za-z_][A-Za-z0-9_]*$/.test(text);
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

/** The Project as segments: Git repo (off for a folder with no git repository) | Folder. */
export function projectModes(git: boolean | null): { value: string; label: string; disabled?: boolean }[] {
  return [
    { value: "git", label: "Git repo", disabled: git === false },
    { value: "folder", label: "Folder" }
  ];
}

/** Help under Project as in Folder mode. */
export const FOLDER_HELP = "The agent edits files in this folder directly. Nothing is copied, and there is no branch to review.";
