// Keeps every copy of a sandbox's MCP servers in step (the sandbox panel's
// MCP section and the Sandboxes drawer's MCP tab are separate elements): a
// window event after anything changes what they show.

/** Window event: a sandbox's MCP servers (`sandbox`) or the MCP store (`sandbox: null`) changed. */
export const MCP_CHANGED_EVENT = "nsb-sandbox-mcp-changed";

export interface McpChangedDetail {
  /** The sandbox whose picks or config changed; `null`: the store changed. */
  sandbox: string | null;
  /** Who changed it (a copy ignores its own change). */
  origin: unknown;
}

/** Say that `sandbox`'s MCP servers (or, with `null`, the store) changed. */
export function announceMcpChanged(sandbox: string | null, origin: unknown = null): void {
  window.dispatchEvent(new CustomEvent<McpChangedDetail>(MCP_CHANGED_EVENT, { detail: { sandbox, origin } }));
}
