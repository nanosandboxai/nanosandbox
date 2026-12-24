// What a sandbox uses from the MCP store, for the MCP picker's instant
// feedback and the Apply bar. A mirror of the Rust `mcp_store::effective`
// (desktop/src-tauri/src/mcp_store.rs), which stays authoritative: a
// sandbox's saved picks come back from Rust (`sandbox_mcp_get`). Pure.
import { count } from "./bulk";
import { effectiveSkillIds, stagedIds as stagedSkillIds, tickSkill } from "./skill-picks";
import type { EntryPicks } from "./ipc/bindings/EntryPicks";
import type { McpEntry } from "./ipc/bindings/McpEntry";
import type { SandboxMcpView } from "./ipc/bindings/SandboxMcpView";

/** No picks: every default server, nothing else. */
export const NO_MCP_PICKS: EntryPicks = { picked: [], excluded: [] };

/** Apply on a stopped sandbox: the notification. */
export const MCP_SAVED_FOR_NEXT_START = "MCP servers saved — loads on next start";

/** Another copy applied this sandbox's servers while ticks were staged here. */
export const MCP_CHANGED_ELSEWHERE = "MCP servers changed elsewhere — review again";

/** A server's row whose name the sandbox's sandbox.yml already uses. */
export const NAME_TAKEN_BY_YML = "Its name is set by sandbox.yml: rename it in the store to use it here.";

// The rules are the Skills store's (same `EntryPicks` shape and pick rules).

/** The ids a sandbox with `picks` uses. */
export function effectiveMcpIds(servers: readonly McpEntry[], picks: EntryPicks): Set<string> {
  return effectiveSkillIds(servers, picks);
}

/** Tick or untick server `id` (a default is unticked by excluding it). */
export function tickMcp(servers: readonly McpEntry[], picks: EntryPicks, id: string, on: boolean): EntryPicks {
  return tickSkill(servers, picks, id, on);
}

/** The servers `staged` ticks differently from `saved`. */
export function stagedMcpIds(servers: readonly McpEntry[], saved: EntryPicks, staged: EntryPicks): string[] {
  return stagedSkillIds(servers, saved, staged);
}

/** The Apply bar: staged ticks or servers changed since they were applied, each counted once. */
export function mcpApplyBar(view: SandboxMcpView, servers: readonly McpEntry[], staged: EntryPicks): { show: boolean; count: number; staged: number } {
  const ids = stagedMcpIds(servers, view.picks, staged);
  const total = new Set([...ids, ...view.pending_ids]).size;
  return { show: total > 0, count: total, staged: ids.length };
}

/** The restart dialog's title: "Restart claude-a3f9c1 to load 2 MCP changes?". */
export function mcpRestartTitle(sandbox: string, n: number): string {
  return `Restart ${sandbox} to load ${count(n, ["MCP change", "MCP changes"])}?`;
}
