// Typed wrappers for the MCP store, its catalogs, imports, Test connection
// and each sandbox's MCP servers (commands/mcp.rs). Secret values travel
// only toward the core (a save or a test); the core never sends one back.
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { call, inTauri } from "./client";
import { announceMcpChanged } from "../mcp-sync";
import type { BrokerNotes } from "./bindings/BrokerNotes";
import type { EntryPicks } from "./bindings/EntryPicks";
import type { McpAddItem } from "./bindings/McpAddItem";
import type { McpAddResult } from "./bindings/McpAddResult";
import type { McpApplyResult } from "./bindings/McpApplyResult";
import type { McpAuthStatus } from "./bindings/McpAuthStatus";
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

/**
 * Probe remote server `id` (as Test connection, 8 s), save what it needs on
 * the entry (`check`) and, for one that signs in with OAuth and has no secret
 * headers, turn OAuth on. Refuses a local server, and a secret header whose
 * value is missing from the secret store (Conflict).
 */
export async function mcpCheck(id: string): Promise<McpEntry> {
  const out = await call<McpEntry>("mcp_check", { id });
  announceMcpChanged(null);
  return out;
}

/** Ignore (or not) what server `id`'s check asks for; an edit of its URL, headers or sign-in clears it. */
export async function mcpIgnore(id: string, ignored: boolean): Promise<McpEntry> {
  const out = await call<McpEntry>("mcp_ignore", { id, ignored });
  announceMcpChanged(null);
  return out;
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

// ── sign-in (commands/mcp_auth.rs; no token ever crosses IPC) ───────────

/** A sign-in changed, or one started (desktop/src-tauri/src/dto.rs `MCP_AUTH_EVENT`). */
export const MCP_AUTH_EVENT = "app://mcp-auth";
/** What the sign-in proxy's start had to tell (`MCP_BROKER_EVENT`). */
export const MCP_BROKER_EVENT = "app://mcp-broker";

/** The sign-in state of every server in the store that signs in with OAuth in the app. */
export function mcpAuthStatus(): Promise<McpAuthStatus[]> {
  return call<McpAuthStatus[]>("mcp_auth_status");
}

/** Sign in to server `id` in the system browser; resolves when the browser comes back (5 minutes at most). */
export function mcpSignIn(id: string): Promise<McpAuthStatus> {
  return call<McpAuthStatus>("mcp_sign_in", { id });
}

/** Refresh the kept sign-in of server `id` again (after "Couldn't refresh"); resolves with the state it ends in (also sent as `app://mcp-auth`). */
export function mcpAuthRetry(id: string): Promise<McpAuthStatus> {
  return call<McpAuthStatus>("mcp_auth_retry", { id });
}

/** Cancel the sign-in of server `id` under way; resolves with its real state (also sent as `app://mcp-auth`). */
export function mcpSignInCancel(id: string): Promise<McpAuthStatus> {
  return call<McpAuthStatus>("mcp_sign_in_cancel", { id });
}

/** Sign out of server `id`: its stored sign-in is deleted. */
export function mcpSignOut(id: string): Promise<McpAuthStatus> {
  return call<McpAuthStatus>("mcp_sign_out", { id });
}

/** What the proxy's start had to tell at this launch (its event may have gone out before the page listened). */
export function mcpBrokerNotes(): Promise<BrokerNotes> {
  return call<BrokerNotes>("mcp_broker_notes");
}

export async function onMcpAuth(cb: (status: McpAuthStatus) => void): Promise<UnlistenFn> {
  if (!inTauri()) return () => {};
  return listen<McpAuthStatus>(MCP_AUTH_EVENT, (event) => cb(event.payload));
}

export async function onMcpBroker(cb: (notes: BrokerNotes) => void): Promise<UnlistenFn> {
  if (!inTauri()) return () => {};
  return listen<BrokerNotes>(MCP_BROKER_EVENT, (event) => cb(event.payload));
}
