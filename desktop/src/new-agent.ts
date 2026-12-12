// Pure helpers for the New sandbox sheet (no DOM, no IPC).
import type { AgentOption } from "./ipc/bindings/AgentOption";
import type { NewAgentReq } from "./ipc/bindings/NewAgentReq";
import type { CheckField } from "./ipc/bindings/CheckField";
import type { CheckMessage } from "./ipc/bindings/CheckMessage";
import type { EntryPicks } from "./ipc/bindings/EntryPicks";
import type { PickRow } from "./ipc/bindings/PickRow";
import { effectiveIds } from "./entry-picks";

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
    picks: { picked: [], excluded: [] },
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
