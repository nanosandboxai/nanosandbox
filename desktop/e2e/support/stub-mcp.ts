// Test-only stub data for the MCP servers page and each sandbox's MCP
// servers (sketch 5m-5p): the MCP store, the official registry's catalog,
// imports, Test connection and the sandbox panel (see ipc-stub.ts).
// Stateful: adds, edits, deletes, defaults, catalogs and applies stick.
import type { CatalogMcp } from "../../src/ipc/bindings/CatalogMcp";
import type { EntryPicks } from "../../src/ipc/bindings/EntryPicks";
import type { McpAddItem } from "../../src/ipc/bindings/McpAddItem";
import type { McpAddResult } from "../../src/ipc/bindings/McpAddResult";
import type { McpCatalogEntry } from "../../src/ipc/bindings/McpCatalogEntry";
import type { McpCatalogInput } from "../../src/ipc/bindings/McpCatalogInput";
import type { McpEntry } from "../../src/ipc/bindings/McpEntry";
import type { McpImportCandidate } from "../../src/ipc/bindings/McpImportCandidate";
import type { McpInput } from "../../src/ipc/bindings/McpInput";
import type { McpItem } from "../../src/ipc/bindings/McpItem";
import type { McpItemInput } from "../../src/ipc/bindings/McpItemInput";
import type { McpSource } from "../../src/ipc/bindings/McpSource";
import type { McpTestResult } from "../../src/ipc/bindings/McpTestResult";
import type { McpTransportSetting } from "../../src/ipc/bindings/McpTransportSetting";
import type { SandboxMcpView } from "../../src/ipc/bindings/SandboxMcpView";

declare global {
  interface Window {
    /** `mcp_add` refuses the server of this name. */
    __NSB_MCP_ADD_FAIL__?: string;
    /** `sandbox_mcp_apply` answers that the sandbox is stopped (default: running). */
    __NSB_MCP_APPLY_STOPPED__?: boolean;
    /** `sandbox_mcp_apply` refuses with this message. */
    __NSB_MCP_APPLY_FAIL__?: string;
    /** `sandbox_mcp_get`: the sandbox's agent (default `claude`); `aider` can't use MCP servers. */
    __NSB_MCP_AGENT__?: string;
    /** `sandbox_mcp_get` says the app can't recreate it. */
    __NSB_MCP_NO_RECREATE__?: boolean;
    /** `mcp_usage`: the sandboxes using each server, by name. */
    __NSB_MCP_USAGE__?: Record<string, string[]>;
    /** `mcp_test` calls' inputs, in order. */
    __NSB_MCP_TESTS__?: McpInput[];
    /** `mcp_save` calls' inputs, in order. */
    __NSB_MCP_SAVES__?: McpInput[];
    /** `sandbox_mcp_apply` calls, in order. */
    __NSB_MCP_APPLIES__?: { sandbox: string; picks: EntryPicks }[];
    /** `sandbox_mcp_save_picks` calls, in order. */
    __NSB_MCP_PICK_SAVES__?: { sandbox: string; picks: EntryPicks }[];
  }
}

const err = (code: string, message: string) => ({ code, message });

const item = (key: string, value: string | null, secret = false): McpItem => ({ key, value: secret ? null : value, secret_id: secret ? `5ec${key.length.toString(16).padStart(13, "0")}` : null });

function entry(id: string, name: string, description: string, source: McpSource, transport: McpTransportSetting, on = false): McpEntry {
  return { id, name, description, source, transport, default: on, changed_ms: 0 };
}

const OFFICIAL = "official";

/** The official registry's catalog (sketch 5n). */
function catalogItems(): CatalogMcp[] {
  const opt = (label: string, input: McpInput, needs = false, notes: Record<string, string> = {}) => ({ label, input, needs_input: needs, notes });
  return [
    {
      source_id: OFFICIAL,
      source_name: "Official MCP registry",
      server: "com.linear/linear",
      title: "Linear",
      description: "Issues, projects and cycles in Linear",
      version: "1.4.0",
      website_url: "https://linear.app",
      options: [opt("Remote", { id: null, name: "linear", description: "Issues, projects and cycles in Linear", transport: { kind: "http", url: "https://mcp.linear.app/mcp", headers: [] }, default: false })],
      installed_id: null
    },
    {
      source_id: OFFICIAL,
      source_name: "Official MCP registry",
      server: "io.github.acme/weather",
      title: "Weather",
      description: "Forecasts and alerts",
      version: "2.0.1",
      website_url: null,
      options: [
        opt(
          "npm",
          { id: null, name: "weather", description: "Forecasts and alerts", transport: { kind: "stdio", command: "npx", args: ["-y", "@acme/weather@2.0.1"], env: [{ key: "WEATHER_API_KEY", value: null, secret: true, required: true }] }, default: false },
          true,
          { WEATHER_API_KEY: "Your API key from acme.dev" }
        )
      ],
      installed_id: null
    },
    {
      source_id: OFFICIAL,
      source_name: "Official MCP registry",
      server: "io.github.upstash/context7",
      title: "Context7",
      description: "Up-to-date library docs",
      version: "4.9.9",
      website_url: null,
      // An optional API key: added without it (left out), set it later in Edit.
      options: [opt("Remote", { id: null, name: "context7", description: "Up-to-date library docs", transport: { kind: "http", url: "https://mcp.context7.com/mcp", headers: [{ key: "Authorization", value: null, secret: true }] }, default: false }, false, { Authorization: "API key for authentication." })],
      installed_id: null
    },
    {
      source_id: OFFICIAL,
      source_name: "Official MCP registry",
      server: "io.github.modelcontextprotocol/filesystem",
      title: "Filesystem",
      description: "Read and write files in the workspace",
      version: "0.6.2",
      website_url: null,
      options: [opt("npm", { id: null, name: "filesystem", description: "Read and write files in the workspace", transport: { kind: "stdio", command: "npx", args: ["-y", "@modelcontextprotocol/server-filesystem@0.6.2", "/home/developer"], env: [] }, default: false })],
      installed_id: null
    }
  ];
}

/** As mcp_store.rs `save`: an item with no value is refused when required, left out when not; a secret with none keeps the stored one. */
function storedItems(list: McpItemInput[], old: McpItem[]): McpItem[] {
  const out: McpItem[] = [];
  for (const i of list) {
    const typed = i.value !== null && i.value !== "" ? i.value : null;
    const kept = old.find((o) => o.key === i.key)?.secret_id ?? null;
    if (typed === null && !(i.secret && kept !== null)) {
      if (i.required === true) throw err("Conflict", `Type a value for ${i.key}`);
      continue;
    }
    const extra = { ...(i.required === true ? { required: true } : {}), ...(i.format ? { format: i.format } : {}) };
    out.push(i.secret ? { key: i.key, value: null, secret_id: kept ?? `5ec${Math.random().toString(16).slice(2, 15).padEnd(13, "0")}`, ...extra } : { key: i.key, value: typed, secret_id: null, ...extra });
  }
  return out;
}

export class McpStub {
  private servers: McpEntry[] = [
    entry("0000000000000d01", "github", "Repositories, issues and pull requests", { kind: "custom", from: null }, { kind: "stdio", command: "npx", args: ["-y", "@modelcontextprotocol/server-github"], env: [item("GITHUB_TOKEN", null, true)] }, true),
    entry("0000000000000d02", "sentry", "Errors and performance issues", { kind: "catalog", catalog: OFFICIAL, server: "io.sentry/sentry", version: "1.0.0" }, { kind: "http", url: "https://mcp.sentry.dev/mcp", headers: [item("Authorization", null, true)] }),
    entry("0000000000000d03", "postgres", "Read-only SQL on the dev database", { kind: "imported", from: "/Users/me/.cursor/mcp.json" }, { kind: "stdio", command: "uvx", args: ["mcp-server-postgres", "postgres://localhost/dev"], env: [] }),
    entry("0000000000000d04", "legacy-docs", "Docs search over SSE", { kind: "custom", from: null }, { kind: "sse", url: "https://docs.example.com/sse", headers: [] })
  ];
  private catalogs: McpCatalogEntry[] = [{ id: OFFICIAL, name: "Official MCP registry", url: "https://registry.modelcontextprotocol.io", enabled: true, builtin: true, count: 3, last_error: null, fetched_ms: Date.UTC(2026, 11, 14) }];
  private next = 0x200;
  private sandboxes = new Map<string, { picks: EntryPicks; restart: boolean }>();

  private id(): string {
    return (this.next++).toString(16).padStart(16, "0");
  }

  private save(input: McpInput, source: McpSource | null): McpEntry {
    (window.__NSB_MCP_SAVES__ ??= []).push(input);
    if (!/^[A-Za-z0-9][A-Za-z0-9_-]*$/.test(input.name)) throw err("Conflict", "Name: Letters, digits, - and _ only");
    if (this.servers.some((s) => s.name === input.name && s.id !== input.id)) throw err("Conflict", `Name: ${input.name} exists`);
    const was = this.servers.find((s) => s.id === input.id);
    const old = was ? (was.transport.kind === "stdio" ? was.transport.env : was.transport.headers) : [];
    const t = input.transport;
    const transport: McpTransportSetting = t.kind === "stdio" ? { kind: "stdio", command: t.command, args: t.args, env: storedItems(t.env, old) } : { kind: t.kind, url: t.url, headers: storedItems(t.headers, old) };
    const nextSource: McpSource = source ?? (was ? (was.source.kind === "catalog" ? { kind: "custom", from: was.source.server } : was.source) : { kind: "custom", from: null });
    const next = entry(was?.id ?? this.id(), input.name, input.description, nextSource, transport, input.default);
    this.servers = was ? this.servers.map((s) => (s.id === was.id ? next : s)) : [...this.servers, next];
    return next;
  }

  private add(i: McpAddItem): McpAddResult {
    const key = i.input.name;
    if (window.__NSB_MCP_ADD_FAIL__ === key) return { key, ok: null, error: `${key}: could not be added` };
    try {
      return { key, ok: this.save({ ...i.input, id: null }, i.source), error: null };
    } catch (e) {
      return { key, ok: null, error: `${key}: ${(e as { message: string }).message}` };
    }
  }

  private scan(path: string): McpImportCandidate[] {
    const input = (name: string, transport: McpInput["transport"]): McpInput => ({ id: null, name, description: "", transport, default: false });
    return [
      { from: path, input: input("notion", { kind: "http", url: "https://mcp.notion.com/mcp", headers: [{ key: "Authorization", value: "Bearer secret_x", secret: true }] }), error: null },
      { from: path, input: input("puppeteer", { kind: "stdio", command: "npx", args: ["-y", "@modelcontextprotocol/server-puppeteer"], env: [] }), error: null },
      { from: path, input: input("postgres", { kind: "stdio", command: "uvx", args: ["mcp-server-postgres"], env: [] }), error: "Already installed: postgres" }
    ];
  }

  private test(input: McpInput): McpTestResult {
    (window.__NSB_MCP_TESTS__ ??= []).push(input);
    if (input.transport.kind === "stdio") return { ok: false, server_name: null, server_version: null, tools: null, error: "Test connection is for remote servers only.", oauth: false };
    if (input.transport.url.includes("denied")) return { ok: false, server_name: null, server_version: null, tools: null, error: "The server refused the credentials (HTTP 401). Check the headers.", oauth: false };
    // A server that signs in with OAuth (Linear, Notion, …): reachable, the agent signs in.
    if (input.transport.url.includes("oauth") || input.transport.url.includes("linear")) return { ok: true, server_name: null, server_version: null, tools: null, error: null, oauth: true };
    return { ok: true, server_name: "sentry-mcp", server_version: "1.2.0", tools: 14, error: null, oauth: false };
  }

  private saveCatalog(input: McpCatalogInput): McpCatalogEntry {
    if (input.url.includes("unreachable")) throw err("Conflict", `URL: can't reach ${input.url}: connection refused`);
    const added: McpCatalogEntry = { id: this.id(), name: input.name, url: input.url, enabled: true, builtin: false, count: 0, last_error: null, fetched_ms: Date.UTC(2026, 11, 15) };
    this.catalogs = [...this.catalogs, added];
    return added;
  }

  private view(sandbox: string): SandboxMcpView {
    const agent = window.__NSB_MCP_AGENT__ ?? "claude";
    const mine = this.sandboxes.get(sandbox) ?? { picks: { picked: [], excluded: [] }, restart: false };
    const effective = this.servers.filter((s) => mine.picks.picked.includes(s.id) || (s.default && !mine.picks.excluded.includes(s.id)));
    const noSse = agent === "codex" || agent === "goose" || agent === "opencode";
    return {
      sandbox,
      managed: true,
      supported: !["aider", "oh-my-claude", "oh-my-codex", "oh-my-openagent"].includes(agent),
      agent,
      effective,
      picks: mine.picks,
      pending_changes: 0,
      pending_ids: [],
      restart_pending: mine.restart,
      yml: [{ name: "fs", summary: "mcp-server-filesystem /workspace", remote: false, enabled: true }],
      skipped_ids: noSse ? this.servers.filter((s) => s.transport.kind === "sse").map((s) => s.id) : [],
      conflict_ids: this.servers.filter((s) => s.name === "fs").map((s) => s.id),
      can_recreate: window.__NSB_MCP_NO_RECREATE__ !== true
    };
  }

  private apply(sandbox: string, picks: EntryPicks) {
    (window.__NSB_MCP_APPLIES__ ??= []).push({ sandbox, picks });
    if (window.__NSB_MCP_APPLY_FAIL__) throw err("Conflict", window.__NSB_MCP_APPLY_FAIL__);
    const running = window.__NSB_MCP_APPLY_STOPPED__ !== true;
    this.sandboxes.set(sandbox, { picks, restart: running });
    const used = this.servers.filter((s) => picks.picked.includes(s.id) || (s.default && !picks.excluded.includes(s.id)));
    return { servers: used.length, skipped: [], running };
  }

  /** `sandbox` (re)started: it loads its applied servers. */
  started(sandbox: string): void {
    const mine = this.sandboxes.get(sandbox);
    if (mine) this.sandboxes.set(sandbox, { ...mine, restart: false });
  }

  /** Answer this module's commands; `undefined` for any other. */
  handle(cmd: string, args: Record<string, unknown>): unknown {
    switch (cmd) {
      case "mcp_list":
        return this.servers;
      case "mcp_save":
        return this.save(args.input as McpInput, null);
      case "mcp_delete": {
        const ids = args.ids as string[];
        this.servers = this.servers.filter((s) => !ids.includes(s.id));
        return { sandboxes_updated: [], sandboxes_unreadable: [] };
      }
      case "mcp_usage":
        return window.__NSB_MCP_USAGE__?.[this.servers.find((s) => s.id === args.id)?.name ?? ""] ?? [];
      case "mcp_set_default":
        this.servers = this.servers.map((s) => (s.id === args.id ? { ...s, default: args.on === true } : s));
        return this.servers.find((s) => s.id === args.id);
      case "mcp_catalog": {
        const q = String(args.query ?? "").toLowerCase();
        const items = catalogItems()
          .filter((c) => this.catalogs.some((k) => k.id === c.source_id && k.enabled))
          .filter((c) => q === "" || c.server.toLowerCase().includes(q) || c.title.toLowerCase().includes(q))
          .map((c) => ({ ...c, installed_id: this.servers.find((s) => s.source.kind === "catalog" && s.source.server === c.server)?.id ?? null }));
        return { items, fetched_ms: Date.UTC(2026, 11, 14), offline: false, errors: [] };
      }
      case "mcp_add":
        return (args.items as McpAddItem[]).map((i) => this.add(i));
      case "mcp_import_scan":
        return this.scan(String(args.path));
      case "mcp_import_locations":
        return [
          { label: "Claude Desktop", path: "/Users/me/Library/Application Support/Claude/claude_desktop_config.json" },
          { label: "Cursor", path: "/Users/me/.cursor/mcp.json" }
        ];
      case "mcp_test":
        return this.test(args.input as McpInput);
      case "mcp_catalogs":
        return this.catalogs;
      case "mcp_catalog_save":
        return this.saveCatalog(args.input as McpCatalogInput);
      case "mcp_catalog_set_enabled":
        this.catalogs = this.catalogs.map((c) => (c.id === args.id ? { ...c, enabled: args.on === true } : c));
        return this.catalogs.find((c) => c.id === args.id);
      case "mcp_catalog_delete":
        this.catalogs = this.catalogs.filter((c) => c.id !== args.id);
        return null;
      case "sandbox_mcp_get":
        return this.view(String(args.sandbox));
      case "sandbox_mcp_apply":
        return this.apply(String(args.sandbox), args.picks as EntryPicks);
      case "sandbox_mcp_save_picks": {
        const sandbox = String(args.sandbox);
        const picks = args.picks as EntryPicks;
        (window.__NSB_MCP_PICK_SAVES__ ??= []).push({ sandbox, picks });
        this.sandboxes.set(sandbox, { picks, restart: this.sandboxes.get(sandbox)?.restart ?? false });
        return null;
      }
      default:
        return undefined;
    }
  }
}
