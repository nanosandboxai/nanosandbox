// The MCP servers page's pure rules: the Add servers sheet's labels, keys
// and its one result notification, the dialog's rows and field errors, Test
// connection's line and the Catalogs sheet's status (sketch 5m-5p).
import { count, listNames } from "./bulk";
import type { NotifyOptions } from "./notices";
import { MCP_SERVER, MCP_SOURCE } from "./mcp";
import type { CatalogMcp } from "./ipc/bindings/CatalogMcp";
import type { McpCatalogEntry } from "./ipc/bindings/McpCatalogEntry";
import type { McpEntry } from "./ipc/bindings/McpEntry";
import type { McpImportCandidate } from "./ipc/bindings/McpImportCandidate";
import type { McpInput } from "./ipc/bindings/McpInput";
import type { McpItemInput } from "./ipc/bindings/McpItemInput";
import type { McpTestResult } from "./ipc/bindings/McpTestResult";

/** Column widths (%) of the MCP servers table: checkbox, Name, Description, Transport, Source, Default, Connection, actions (Edit, Delete). */
export const MCP_COLUMNS = [2.5, 15, 17, 11, 13, 8, 24, 9.5] as const;

/** What the empty MCP servers page says. */
export const MCP_EMPTY = "No MCP servers yet. An MCP server gives an agent tools: issues, docs, databases. Add some from a catalog or another tool's config, or set one up.";

/** What the editor says before a catalog server is saved. */
export const MCP_CATALOG_EDIT_WARNING = "Saving turns this into a custom server; it will no longer follow its catalog.";

/** The placeholder of a stored secret's value on Edit. */
export const STORED_PLACEHOLDER = "Stored — leave empty to keep";

/** "4 MCP servers · 1 default" (page subtitle). */
export function mcpSummary(servers: readonly McpEntry[]): string {
  return `${count(servers.length, MCP_SERVER)} · ${servers.filter((s) => s.default).length} default`;
}

/** The Add servers sheet's button: "Add server", "Add 3 servers" ("Add servers", off, at 0). */
export function addLabel(n: number): string {
  if (n === 1) return "Add server";
  return n === 0 ? "Add servers" : `Add ${n} servers`;
}

/** The sheet's key of a catalog row (one per catalog: the same server in two catalogs is two rows). */
export function catalogKey(item: CatalogMcp): string {
  return `catalog:${item.source_id}/${item.server}`;
}

/** The sheet's key of an import candidate (its file and name). */
export function importKey(c: McpImportCandidate): string {
  return `import:${c.from}#${c.input.name}`;
}

/** The sheet's key of a stored server. */
export function installedKey(id: string): string {
  return `installed:${id}`;
}

/** The stored server id of an installed key (null for any other key). */
export function installedId(key: string): string | null {
  return key.startsWith("installed:") ? key.slice("installed:".length) : null;
}

/** One server an Add could not add: its name and why. */
export interface AddFailure {
  name: string;
  error: string;
}

/**
 * The one notification for an Add: "Added 3 MCP servers" ("Picked …" from a
 * sandbox's picker, `verb`); a warning naming each failed server and why
 * when some failed; an error when none was added.
 */
export function addNotice(ok: number, failed: readonly AddFailure[], verb: "Added" | "Picked" = "Added"): NotifyOptions {
  if (failed.length === 0) return { tone: "success", title: `${verb} ${count(ok, MCP_SERVER)}`, source: MCP_SOURCE };
  const names = failed.map((f) => f.name);
  const detail = failed.map((f) => (f.error.startsWith(`${f.name}:`) ? f.error : `${f.name}: ${f.error}`)).join(". ");
  const raw = failed.map((f) => `${f.name}: ${f.error}`).join("\n");
  if (ok === 0) return { tone: "error", title: `Could not add ${listNames(names)}`, detail, raw, source: MCP_SOURCE };
  return { tone: "warning", title: `${verb} ${count(ok, MCP_SERVER)}, could not add ${listNames(names)}`, detail, raw, source: MCP_SOURCE };
}

/** The dialog's field a save refusal is about ("Name: …" → name); null: the dialog's own line. */
export type McpField = "name" | "url" | "command" | "header" | "variable" | "clientId" | "clientSecret";

const FIELD_PREFIX: [string, McpField][] = [
  ["Name:", "name"],
  ["URL:", "url"],
  ["Command:", "command"],
  ["Header:", "header"],
  ["Variable:", "variable"],
  ["Client ID:", "clientId"],
  ["Client secret:", "clientSecret"]
];

/** Split a refusal into its field and the message to show under it. */
export function fieldError(text: string): { field: McpField | null; message: string } {
  for (const [prefix, field] of FIELD_PREFIX) {
    if (text.startsWith(prefix)) return { field, message: text.slice(prefix.length).trim() };
  }
  return { field: null, message: text };
}

/** What Test connection says: "Connected: sentry-mcp 1.2.0 · 14 tools", or why it failed. */
export function testLine(r: McpTestResult): { ok: boolean; text: string } {
  if (r.oauth) return { ok: true, text: OAUTH_TEST_TEXT };
  if (!r.ok) return { ok: false, text: r.error ?? "The server did not answer." };
  const who = [r.server_name, r.server_version].filter((s) => s !== null && s !== "").join(" ");
  const tools = r.tools === null ? "tools not listed" : count(r.tools, ["tool", "tools"]);
  return { ok: true, text: `Connected: ${who || "server"} · ${tools}` };
}

/** One env variable or header as the dialog edits it. */
export interface KvRow {
  key: string;
  value: string;
  secret: boolean;
  /** The server needs it (its catalog says so): left empty, Save is refused. */
  required: boolean;
  /** How the value is sent: `{}` stands for it ("Bearer {}"); null: as typed. */
  format: string | null;
  /** A secret the store keeps (Edit): left empty, it is kept. */
  stored: boolean;
}

/** The dialog's rows of an input's items (a secret with no value is a stored one when `editing`). */
export function kvRows(items: readonly McpItemInput[], editing: boolean): KvRow[] {
  return items.map((i) => ({ key: i.key, value: i.value ?? "", secret: i.secret, required: i.required === true, format: i.format ?? null, stored: editing && i.secret && i.value === null }));
}

/** What the dialog sends for its rows: an empty secret is `value: null` (kept when stored; else refused when required, left out when not). */
export function kvItems(rows: readonly KvRow[]): McpItemInput[] {
  return rows.map((r) => ({
    key: r.key.trim(),
    value: r.secret && r.value === "" ? null : r.value,
    secret: r.secret,
    ...(r.required ? { required: true } : {}),
    ...(r.format !== null ? { format: r.format } : {})
  }));
}

/** Test connection on a server that signs in with OAuth: the dialog picks OAuth, signed in in the app. */
export const OAUTH_TEST_TEXT = "This server signs in with OAuth. Connect it from the MCP page after saving.";

/** A value field's placeholder: kept, required or optional, and how it is sent. */
export function rowPlaceholder(r: KvRow): string {
  if (r.stored) return STORED_PLACEHOLDER;
  const what = r.secret ? "Secret value" : "Value";
  return r.required ? `${what} (required)` : r.format !== null || r.secret ? `${what} (optional — empty: not sent)` : what;
}

/** The line under a row: how the value is sent, then the catalog's note. */
export function rowHint(r: KvRow, note: string | undefined): string {
  const sent = r.format !== null ? `Sent as ${r.format.replace("{}", "<value>")}.` : "";
  return [sent, note ?? ""].filter((s) => s !== "").join(" ");
}

/** Whether saving `next` would change `was` (the editor saves nothing otherwise). */
export function mcpInputChanged(was: McpInput, next: McpInput): boolean {
  return JSON.stringify(was) !== JSON.stringify(next);
}

/** "Catalog Team added — 12 MCP servers". */
export function catalogAddedTitle(entry: McpCatalogEntry): string {
  return `Catalog ${entry.name} added — ${count(entry.count ?? 0, MCP_SERVER)}`;
}

/** A catalog row's status: "12 MCP servers", its last error, or "Not fetched yet". */
export function catalogStatus(entry: McpCatalogEntry): { text: string; error: boolean } {
  if (entry.last_error) return { text: entry.last_error, error: true };
  if (entry.count === null) return { text: "Not fetched yet", error: false };
  return { text: count(entry.count, MCP_SERVER), error: false };
}
