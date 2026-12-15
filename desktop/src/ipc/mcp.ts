// Typed wrappers for the MCP store, its catalogs, imports, Test connection
// and each sandbox's MCP servers (commands/mcp.rs). Secret values travel
// only toward the core (a save or a test); the core never sends one back.
import { call } from "./client";
import { announceMcpChanged } from "../mcp-sync";
import type { EntryPicks } from "./bindings/EntryPicks";
import type { McpAddItem } from "./bindings/McpAddItem";
import type { McpAddResult } from "./bindings/McpAddResult";
import type { McpApplyResult } from "./bindings/McpApplyResult";
import type { McpCatalogEntry } from "./bindings/McpCatalogEntry";
import type { McpCatalogInput } from "./bindings/McpCatalogInput";
import type { McpCatalogList } from "./bindings/McpCatalogList";
import type { McpDeleteResult } from "./bindings/McpDeleteResult";
import type { McpEntry } from "./bindings/McpEntry";
import type { McpImportCandidate } from "./bindings/McpImportCandidate";
import type { McpImportLocation } from "./bindings/McpImportLocation";
import type { McpInput } from "./bindings/McpInput";
import type { McpTestResult } from "./bindings/McpTestResult";
import type { SandboxMcpView } from "./bindings/SandboxMcpView";

// ── the store ───────────────────────────────────────────────────────────

export function mcpList(): Promise<McpEntry[]> {
  return call<McpEntry[]>("mcp_list");
}

/** Add (`input.id: null`) or edit a server. A secret row with `value: null` keeps its stored value. */
export async function mcpSave(input: McpInput): Promise<McpEntry> {
  const out = await call<McpEntry>("mcp_save", { input });
  announceMcpChanged(null);
  return out;
}

/** Delete servers `ids` (and their secret values); they leave every sandbox's picks. */
export async function mcpDelete(ids: string[]): Promise<McpDeleteResult> {
  const out = await call<McpDeleteResult>("mcp_delete", { ids });
  announceMcpChanged(null);
  return out;
}

/** The sandboxes that use server `id`: the delete confirm's names. */
export function mcpUsage(id: string): Promise<string[]> {
  return call<string[]>("mcp_usage", { id });
}

export async function mcpSetDefault(id: string, on: boolean): Promise<McpEntry> {
  const out = await call<McpEntry>("mcp_set_default", { id, on });
  announceMcpChanged(null);
  return out;
}

// ── catalogs, add, import, test ─────────────────────────────────────────

/** The catalogs' servers: cached first pages, or a live search for `query`. */
export function mcpCatalog(query: string, refresh: boolean): Promise<McpCatalogList> {
  return call<McpCatalogList>("mcp_catalog", { query, refresh });
}

/** Add each item independently: one result per item, in order. */
export async function mcpAdd(items: McpAddItem[]): Promise<McpAddResult[]> {
  const out = await call<McpAddResult[]>("mcp_add", { items });
  if (out.some((r) => r.ok !== null)) announceMcpChanged(null);
  return out;
}

/** The servers another tool's config file lists. */
export function mcpImportScan(path: string): Promise<McpImportCandidate[]> {
  return call<McpImportCandidate[]>("mcp_import_scan", { path });
}

/** Other tools' MCP configs found on this computer (and `project`'s .mcp.json). */
export function mcpImportLocations(project: string | null = null): Promise<McpImportLocation[]> {
  return call<McpImportLocation[]>("mcp_import_locations", { project });
}

/** MCP `initialize` + `tools/list` against a remote server's settings; never stored. */
export function mcpTest(input: McpInput): Promise<McpTestResult> {
  return call<McpTestResult>("mcp_test", { input });
}

export function mcpCatalogs(): Promise<McpCatalogEntry[]> {
  return call<McpCatalogEntry[]>("mcp_catalogs");
}

/** Add or edit a custom catalog; its list is fetched once first (a failure saves nothing). */
export function mcpCatalogSave(input: McpCatalogInput): Promise<McpCatalogEntry> {
  return call<McpCatalogEntry>("mcp_catalog_save", { input });
}

export function mcpCatalogSetEnabled(id: string, on: boolean): Promise<McpCatalogEntry> {
  return call<McpCatalogEntry>("mcp_catalog_set_enabled", { id, on });
}

export function mcpCatalogDelete(id: string): Promise<void> {
  return call<void>("mcp_catalog_delete", { id });
}

// ── per sandbox ─────────────────────────────────────────────────────────

/** A sandbox's MCP servers for its panel: what it uses, sandbox.yml rows, changes not applied, a restart owed. */
export function sandboxMcpGet(sandbox: string): Promise<SandboxMcpView> {
  return call<SandboxMcpView>("sandbox_mcp_get", { sandbox });
}

/** Merge `picks` into the agent's config now; `running` in the result: a restart loads them. */
export async function sandboxMcpApply(sandbox: string, picks: EntryPicks, origin: unknown = null): Promise<McpApplyResult> {
  const out = await call<McpApplyResult>("sandbox_mcp_apply", { sandbox, picks });
  announceMcpChanged(sandbox, origin);
  return out;
}

/** Save `picks` as the sandbox's MCP servers without changing its config (before a Recreate). */
export async function sandboxMcpSavePicks(sandbox: string, picks: EntryPicks, origin: unknown = null): Promise<void> {
  await call<null>("sandbox_mcp_save_picks", { sandbox, picks });
  announceMcpChanged(sandbox, origin);
}
