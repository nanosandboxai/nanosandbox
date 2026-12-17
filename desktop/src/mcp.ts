// The MCP store's pure rules shared by the MCP servers page and each
// sandbox's MCP panel: labels, chips and which agents can use a server
// (docs/superpowers/plans/2026-12-15-mcp-store.md).
import type { Noun } from "./bulk";
import type { McpCatalogEntry } from "./ipc/bindings/McpCatalogEntry";
import type { McpEntry } from "./ipc/bindings/McpEntry";
import type { McpInput } from "./ipc/bindings/McpInput";
import type { McpItem } from "./ipc/bindings/McpItem";
import type { McpTransportInput } from "./ipc/bindings/McpTransportInput";
import type { McpTransportSetting } from "./ipc/bindings/McpTransportSetting";

export const MCP_SERVER: Noun = ["MCP server", "MCP servers"];

/** Who reported an MCP notification. */
export const MCP_SOURCE = "mcp";

/** The Transport chip: Local (a command the agent starts in the sandbox) or Remote (a URL; "Remote · SSE" for the older transport). */
export function transportLabel(t: McpTransportSetting | McpTransportInput): string {
  if (t.kind === "stdio") return "Local";
  return t.kind === "sse" ? "Remote · SSE" : "Remote";
}

/** One line for a row: the command line, or the URL. */
export function transportSummary(t: McpTransportSetting | McpTransportInput): string {
  return t.kind === "stdio" ? [t.command, ...t.args].join(" ") : t.url;
}

/** A server's env (local) or headers (remote). */
export function transportItems(t: McpTransportSetting): McpItem[] {
  return t.kind === "stdio" ? t.env : t.headers;
}

/** A server's Source chip: the catalog's name, "Catalog removed", "Custom" or "Imported". */
export function mcpSourceChip(entry: McpEntry, catalogs: readonly McpCatalogEntry[] | null): { label: string; removed: boolean } {
  const s = entry.source;
  if (s.kind === "custom") return { label: "Custom", removed: false };
  if (s.kind === "imported") return { label: "Imported", removed: false };
  if (catalogs === null) return { label: s.catalog, removed: false };
  const found = catalogs.find((c) => c.id === s.catalog);
  return found ? { label: found.name, removed: false } : { label: "Catalog removed", removed: true };
}

/** Agents that read no MCP servers (sandbox::deploy::McpConfigFormat::has_mcp). */
export const NO_MCP_AGENTS: readonly string[] = ["aider", "oh-my-openagent", "oh-my-codex", "oh-my-claude"];

/** Agents that skip `sse` servers (Codex and Goose have no SSE; OpenCode's remote is Streamable HTTP only). */
export const NO_SSE_AGENTS: readonly string[] = ["codex", "goose", "opencode"];

/** Whether `agent` reads MCP servers at all (an unknown agent: yes). */
export function agentHasMcp(agent: string | null): boolean {
  return agent === null || !NO_MCP_AGENTS.includes(agent);
}

/** Whether `agent` skips `entry` (an `sse` server on Codex, Goose or OpenCode). */
export function agentSkips(agent: string | null, entry: McpEntry): boolean {
  return agent !== null && entry.transport.kind === "sse" && NO_SSE_AGENTS.includes(agent);
}

/** What the panel says for an agent with no MCP. */
export const NO_MCP_TEXT = "This agent can't use MCP servers.";

/** What a skipped row says. */
export function skippedText(agent: string): string {
  return `${agentName(agent)} can't use SSE servers: left out of its config.`;
}

/** An agent's display name. */
export function agentName(agent: string): string {
  const names: Record<string, string> = { claude: "Claude", codex: "Codex", goose: "Goose", opencode: "OpenCode", cursor: "Cursor", gemini: "Gemini", crush: "Crush", aider: "Aider" };
  return names[agent] ?? agent;
}

/** An empty New server input (Local). */
export function blankInput(): McpInput {
  return { id: null, name: "", description: "", transport: { kind: "stdio", command: "", args: [], env: [] }, default: false, auth: { kind: "none" } };
}

/** The dialog's input for editing `entry`: secret rows (and an OAuth client secret) carry no value (left empty keeps the stored one). */
export function inputOf(entry: McpEntry): McpInput {
  const rows = (items: McpItem[]) =>
    items.map((i) => ({
      key: i.key,
      value: i.secret_id !== null ? null : (i.value ?? ""),
      secret: i.secret_id !== null,
      ...(i.required === true ? { required: true } : {}),
      ...(i.format ? { format: i.format } : {})
    }));
  const t = entry.transport;
  return {
    id: entry.id,
    name: entry.name,
    description: entry.description,
    transport: t.kind === "stdio" ? { kind: "stdio", command: t.command, args: [...t.args], env: rows(t.env) } : { kind: t.kind, url: t.url, headers: rows(t.headers) },
    default: entry.default,
    auth: entry.auth?.kind === "oauth" ? { kind: "oauth", client_id: entry.auth.client_id, client_secret: null, scopes: [...entry.auth.scopes] } : { kind: "none" }
  };
}
