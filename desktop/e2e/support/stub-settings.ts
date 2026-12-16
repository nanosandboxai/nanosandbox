// Test-only stub of settings.json (settings_get / settings_set) for the
// Settings page and the New sandbox sheet (see ipc-stub.ts). Like the app's
// Rust core it applies a JSON merge patch and rejects out-of-range values.
import type { ApiError } from "../../src/ipc/bindings/ApiError";
import type { ProviderKeyRow } from "../../src/ipc/bindings/ProviderKeyRow";
import type { ProviderKeys } from "../../src/ipc/bindings/ProviderKeys";
import type { SecretStoreStatus } from "../../src/ipc/bindings/SecretStoreStatus";
import type { Settings } from "../../src/ipc/bindings/Settings";
import type { SavedSettings } from "../../src/ipc/bindings/SavedSettings";
import type { SettingsView } from "../../src/ipc/bindings/SettingsView";
import type { StorageSummary } from "../../src/ipc/bindings/StorageSummary";
import type { EntryInput } from "../../src/ipc/bindings/EntryInput";
import type { EntryPicks } from "../../src/ipc/bindings/EntryPicks";
import type { EnvImportPick } from "../../src/ipc/bindings/EnvImportPick";
import type { EnvImportPreview } from "../../src/ipc/bindings/EnvImportPreview";
import type { EnvImportResult } from "../../src/ipc/bindings/EnvImportResult";
import type { EnvVar } from "../../src/ipc/bindings/EnvVar";
import type { SandboxEnv } from "../../src/ipc/bindings/SandboxEnv";
import type { StoreKind } from "../../src/ipc/bindings/StoreKind";
import type { StoreList } from "../../src/ipc/bindings/StoreList";
import { defaultSettings } from "../../src/settings";

type Json = null | boolean | number | string | Json[] | { [k: string]: Json };

function isObject(v: Json | undefined): v is { [k: string]: Json } {
  return typeof v === "object" && v !== null && !Array.isArray(v);
}

/** RFC 7386: objects merge, null removes (→ the default), anything else replaces. */
function merge(target: Json, patch: Json): Json {
  if (!isObject(patch)) return patch;
  const out: { [k: string]: Json } = isObject(target) ? { ...target } : {};
  for (const [k, v] of Object.entries(patch)) {
    if (v === null) delete out[k];
    else out[k] = merge(out[k] ?? null, v);
  }
  return out;
}

/** Fill removed sections/fields back in from the defaults (serde `default`). */
function withDefaults(value: Json): Settings {
  const d = defaultSettings();
  const v = isObject(value) ? value : {};
  const section = <K extends keyof Settings>(k: K): Settings[K] => ({ ...(d[k] as object), ...(isObject(v[k]) ? v[k] : {}) }) as Settings[K];
  return { version: 1, defaults: section("defaults"), keys: section("keys"), env: section("env"), secrets: section("secrets"), skills: section("skills"), mcp: section("mcp"), terminal: section("terminal"), appearance: section("appearance"), updates: section("updates"), shortcuts: {} };
}

/** settings_store.rs `valid_binding`: modifiers in order, then one key code. */
const BINDING = /^(Meta\+)?(Ctrl\+)?(Alt\+)?(Shift\+)?(Key[A-Z]|Digit[0-9]|F([1-9]|1[0-2])|Enter|Tab|Space|Backspace|Delete|Escape|Insert|Home|End|PageUp|PageDown|Arrow(Up|Down|Left|Right)|Bracket(Left|Right)|Slash|Backslash|Comma|Period|Minus|Equal|Semicolon|Quote|Backquote)$/;

/** `shortcuts` in a patch replaces the whole map (null resets it), like the app. */
function shortcutsFrom(value: Json, current: Settings["shortcuts"]): Settings["shortcuts"] {
  if (value === undefined) return current;
  if (value === null) return {};
  if (!isObject(value)) throw conflict("shortcuts must be an object");
  const out: Settings["shortcuts"] = {};
  for (const [id, b] of Object.entries(value)) {
    if (b !== null && (typeof b !== "string" || !BINDING.test(b))) throw conflict(`shortcuts.${id} is not a key binding`);
    out[id] = b;
  }
  return out;
}

function conflict(message: string): ApiError {
  return { code: "Conflict", message };
}

/** Settings → Provider keys as sketched in settings-variants.html Variant A (names only). */
function keyRows(): ProviderKeyRow[] {
  return [
    { key: "ANTHROPIC_API_KEY", used_by: ["claude", "goose"], source: "Stored", stored: true, added: false },
    { key: "OPENAI_API_KEY", used_by: ["codex", "aider"], source: "Environment", stored: false, added: false },
    { key: "OPENROUTER_API_KEY", used_by: ["goose", "opencode"], source: "LoginShell", stored: false, added: false },
    { key: "GEMINI_API_KEY", used_by: ["gemini"], source: "Missing", stored: false, added: false },
    // Added in Settings (Add key), passed to every agent.
    { key: "MY_PROXY_TOKEN", used_by: [], source: "Stored", stored: true, added: true }
  ];
}

/** A slice of the catalog for Add key's suggestions (names only). */
const CATALOG: ProviderKeys["catalog"] = [
  { key: "ANTHROPIC_API_KEY", used_by: ["claude", "goose"] },
  { key: "BAKERYHUB_API_KEY", used_by: ["opencode"] },
  { key: "GEMINI_API_KEY", used_by: ["gemini"] },
  { key: "OPENAI_API_KEY", used_by: ["codex", "aider"] },
  { key: "OPENROUTER_API_KEY", used_by: ["goose", "opencode"] }
];

/** The `.env` file the stub's file picker returns for Import / Load .env file. */
export const STUB_ENV_FILE = "/Users/me/devdone-labs/nanosandbox/.env";

/** A store entry as the stub keeps it (a secret's value is never here: it stays in "Rust"). */
type StubEntry = { id: string; kind: StoreKind; name: string; variable: string; value: string | null; default: boolean; changed_ms: number; missing?: boolean };

/** The Secrets and Environment stores as sketched. */
function storeEntries(): StubEntry[] {
  return [
    { id: "00000000000000a1", kind: "secret", name: "GITHUB_TOKEN", variable: "GITHUB_TOKEN", value: null, default: true, changed_ms: 0 },
    { id: "00000000000000a2", kind: "secret", name: "work-openai", variable: "OPENAI_API_KEY", value: null, default: false, changed_ms: 0 },
    // A secret whose value left the secret store ("Value missing").
    { id: "00000000000000a3", kind: "secret", name: "personal-openai", variable: "OPENAI_API_KEY", value: null, default: false, changed_ms: 0, missing: true },
    { id: "00000000000000b1", kind: "env", name: "NODE_ENV", variable: "NODE_ENV", value: "development", default: true, changed_ms: 0 },
    { id: "00000000000000b2", kind: "env", name: "HTTP_PROXY", variable: "HTTP_PROXY", value: "http://proxy.internal:3128", default: true, changed_ms: 0 },
    { id: "00000000000000b3", kind: "env", name: "staging-api", variable: "API_URL", value: "https://staging.internal", default: false, changed_ms: 0 }
  ];
}

/** What the stub's `.env` file holds (store_import_preview; a secret-looking value stays in "Rust"). */
const ENV_FILE_ROWS: EnvImportPreview["rows"] = [
  { line: 1, name: "OPENAI_API_KEY", value: null, kind: "secret", exists: [] },
  { line: 2, name: "NODE_ENV", value: "production", kind: "env", exists: [] },
  { line: 4, name: "LOG_LEVEL", value: "debug", kind: "env", exists: [] }
];

/** entry_store.rs `effective`: picks first (one per variable), then the defaults not excluded. */
function effective(entries: readonly StubEntry[], picks: EntryPicks): StubEntry[] {
  const vars = new Set<string>();
  const out: StubEntry[] = [];
  for (const id of picks.picked) {
    const e = entries.find((x) => x.id === id);
    if (e && !vars.has(e.variable)) {
      vars.add(e.variable);
      out.push(e);
    }
  }
  for (const e of entries) {
    if (e.default && !picks.excluded.includes(e.id) && !picks.picked.includes(e.id) && !vars.has(e.variable)) {
      vars.add(e.variable);
      out.push(e);
    }
  }
  return out;
}

/** entry_store.rs `tick(.., on: true)`: ticking unticks every other entry for its variable. */
function tick(entries: readonly StubEntry[], picks: EntryPicks, id: string): EntryPicks {
  const entry = entries.find((e) => e.id === id);
  if (!entry) return picks;
  let picked = picks.picked.filter((p) => p === id || entries.find((e) => e.id === p)?.variable !== entry.variable);
  const excluded = [...picks.excluded.filter((x) => x !== id)];
  for (const other of entries) {
    if (other.id !== id && other.variable === entry.variable && other.default && !excluded.includes(other.id)) excluded.push(other.id);
  }
  if (!entry.default && !picked.includes(id)) picked = [...picked, id];
  return { picked, excluded };
}

const GIB = 1024 ** 3;
const MIB = 1024 ** 2;

/** The sketch's disk usage (screen 7, Runtime & storage). */
function storage(): StorageSummary {
  const categories = [
    { label: "images", bytes: 4.2 * GIB },
    { label: "sandboxes", bytes: 3.2 * GIB },
    { label: "clones", bytes: 2.1 * GIB },
    { label: "sessions", bytes: 640 * MIB },
    { label: "bundles", bytes: 420 * MIB }
  ];
  return { home: "/Users/me/.nanosandbox", categories, total_bytes: categories.reduce((s, c) => s + c.bytes, 0), disk_free_bytes: 200 * GIB };
}

export class SettingsStub {
  private value: Settings;
  /** One more per save, as the core's `SettingsStore` counts them. */
  private revision = 0;
  private keys: ProviderKeyRow[] = keyRows();
  /** Values in the stubbed secret store (paths are made up; no value is ever here). */
  private vaultCount = 2;
  private entries: StubEntry[] = storeEntries();
  private nextEntry = 1;
  /** Each sandbox's picks (sandbox_picks_set), and whether they changed since it was created. */
  private sandboxEnv = new Map<string, { picks: EntryPicks; pending: boolean; envFile?: string | null }>([
    ["claude-a3f9c1", { picks: { picked: [], excluded: [] }, pending: false }]
  ]);

  /** A sandbox the stub created starts with the New sandbox sheet's picks and env file. */
  seedSandboxEnv(name: string, picks: EntryPicks, envFile: string | null = null): void {
    this.sandboxEnv.set(name, { picks, pending: false, envFile });
  }

  private picksOf(name: string): EntryPicks {
    return this.sandboxEnv.get(name)?.picks ?? { picked: [], excluded: [] };
  }

  /** `/env` (pane_env_list): the variables a sandbox uses, a secret masked. */
  envListOf(name: string): EnvVar[] {
    return effective(this.entries, this.picksOf(name)).map((e) => ({ key: e.variable, masked: e.kind === "secret" ? "****" : (e.value ?? "") }));
  }

  /** `/env KEY=VALUE` (pane_env_set): a new secret entry the sandbox picks (the value stays in "Rust"). */
  envSet(name: string, key: string): void {
    const taken = (n: string) => this.entries.some((e) => e.kind === "secret" && e.name === n);
    let entryName = taken(key) ? `${key} (${name})` : key;
    for (let n = 2; taken(entryName); n++) entryName = `${key} (${name}, ${n})`;
    const entry = this.addEntry("secret", { id: null, name: entryName, variable: key, value: null, default: false });
    this.setPicks(name, tick(this.entries, this.picksOf(name), entry.id));
  }

  private usedBy(id: string): string[] {
    return [...this.sandboxEnv.entries()].filter(([, s]) => effective(this.entries, s.picks).some((e) => e.id === id)).map(([n]) => n);
  }

  private storeList(kind: StoreKind): StoreList {
    return {
      entries: this.entries
        .filter((e) => e.kind === kind)
        .map((e) => ({ id: e.id, name: e.name, variable: e.variable, value: e.value, default: e.default, changed_ms: e.changed_ms, missing: e.missing === true, used_by: this.usedBy(e.id) })),
      store: "encrypted secret store"
    };
  }

  private addEntry(kind: StoreKind, input: EntryInput): StubEntry {
    const entry: StubEntry = {
      id: (this.nextEntry++).toString(16).padStart(16, "c"),
      kind,
      name: input.name,
      variable: input.variable,
      value: kind === "secret" ? null : (input.value ?? ""),
      default: input.default,
      changed_ms: Date.now()
    };
    this.entries = [...this.entries, entry];
    return entry;
  }

  /** store_save: like the app, a taken name or a second default for one variable is refused. */
  private saveEntry(kind: StoreKind, input: EntryInput): StoreList {
    if (this.entries.some((e) => e.kind === kind && e.name === input.name && e.id !== input.id)) throw conflict(`${input.name} exists`);
    const first = input.default ? this.entries.find((e) => e.default && e.variable === input.variable && e.id !== input.id) : undefined;
    if (first) throw conflict(`${first.name} already sets ${input.variable} for all sandboxes; turn its default off first`);
    if (input.id === null) {
      this.addEntry(kind, input);
    } else {
      this.entries = this.entries.map((e) =>
        e.id === input.id
          ? { ...e, name: input.name, variable: input.variable, default: input.default, value: kind === "secret" ? null : (input.value ?? e.value), missing: kind === "secret" && input.value === null ? e.missing : false, changed_ms: Date.now() }
          : e
      );
    }
    return this.storeList(kind);
  }

  private sandboxEnvOf(name: string): SandboxEnv {
    const mine = this.sandboxEnv.get(name) ?? { picks: { picked: [], excluded: [] }, pending: false };
    const used = effective(this.entries, mine.picks);
    const row = (e: StubEntry) => ({ id: e.id, kind: e.kind, name: e.name, variable: e.variable, value: e.value, default: e.default, ticked: used.includes(e), missing: e.missing === true });
    return {
      sandbox: name,
      entries: [...this.entries.filter((e) => e.kind === "secret"), ...this.entries.filter((e) => e.kind === "env")].map(row),
      picks: mine.picks,
      env_file: mine.envFile ?? null,
      env_file_error: null,
      pending: mine.pending,
      managed: true,
      changed_since_start: false,
      recreate_blocked: null
    };
  }

  private setPicks(name: string, picks: EntryPicks): SandboxEnv {
    this.sandboxEnv.set(name, { ...this.sandboxEnv.get(name), picks, pending: true });
    return this.sandboxEnvOf(name);
  }

  /** store_import_apply: each pick into its store (an entry of that name there has its value replaced). */
  private importEntries(picks: readonly EnvImportPick[]): EnvImportResult {
    for (const p of picks) {
      const value = ENV_FILE_ROWS.find((x) => x.name === p.name)?.value ?? "from-file";
      const was = this.entries.find((e) => e.kind === p.kind && e.name === p.name);
      this.saveEntry(p.kind, was ? { id: was.id, name: was.name, variable: was.variable, value, default: was.default } : { id: null, name: p.name, variable: p.name, value, default: false });
    }
    return { env: this.storeList("env"), secrets: this.storeList("secret") };
  }

  private secretStore(): SecretStoreStatus {
    return {
      label: "encrypted secret store",
      vault: "/Users/me/.nanosandbox/desktop/secrets.vault",
      key_file: "/Users/me/.nanosandbox/desktop/secrets.key",
      count: this.vaultCount,
      problem: null,
      keychain: { ran: true, at_ms: 0, imported: ["ANTHROPIC_API_KEY", "MY_PROXY_TOKEN"], failed: [], error: null, unavailable: null },
      importing: false
    };
  }

  private providerKeys(): ProviderKeys {
    return {
      rows: this.keys,
      catalog: CATALOG,
      agents: ["claude", "codex", "gemini", "cursor", "goose", "opencode", "aider"],
      store: "encrypted secret store",
      import_login_shell: this.value.keys.import_login_shell,
      login_shell: { ran: this.value.keys.import_login_shell, imported: this.value.keys.import_login_shell ? ["OPENROUTER_API_KEY"] : [], error: null }
    };
  }

  /** key_add: like the app, a listed name is refused; the value only flips the source. */
  private addKey(args: Record<string, unknown>): ProviderKeys {
    const name = String(args.name ?? "");
    if (this.keys.some((r) => r.key === name)) throw conflict(`${name} is already in the list; use its Set key or Edit`);
    const cat = CATALOG.find((c) => c.key === name);
    const agents = Array.isArray(args.agents) ? args.agents.map(String) : [];
    const valued = typeof args.value === "string" && args.value !== "";
    const row: ProviderKeyRow = { key: name, used_by: cat ? cat.used_by : agents, source: valued ? "Stored" : "Missing", stored: valued, added: true };
    this.keys = [...this.keys, row].sort((a, b) => a.key.localeCompare(b.key));
    return this.providerKeys();
  }

  /** key_delete: an added row goes; any other loses its stored value. */
  private deleteKey(name: unknown): ProviderKeys {
    const row = this.keys.find((r) => r.key === name);
    if (row?.added) {
      this.keys = this.keys.filter((r) => r !== row);
      return this.providerKeys();
    }
    return this.keyRow(name, (r) => ({ ...r, stored: false, source: r.source === "Stored" ? "Missing" : r.source }));
  }

  private keyRow(key: unknown, f: (r: ProviderKeyRow) => ProviderKeyRow): ProviderKeys {
    this.keys = this.keys.map((r) => (r.key === key ? f(r) : r));
    return this.providerKeys();
  }

  constructor(initial: Partial<Settings> = {}) {
    // The variant shows the login-shell import on.
    this.value = { ...defaultSettings(), keys: { import_login_shell: true, custom: [] }, ...initial };
  }

  private set(patch: Json): Settings {
    if (!isObject(patch)) throw conflict("a settings patch must be a JSON object");
    const { shortcuts, ...rest } = patch;
    const next = { ...withDefaults(merge(this.value as unknown as Json, rest)), shortcuts: shortcutsFrom(shortcuts, this.value.shortcuts) };
    const t = next.terminal;
    if (t.font_size < 10 || t.font_size > 20) throw conflict(`terminal.font_size ${t.font_size} is outside 10–20 px`);
    if (t.scrollback < 1000 || t.scrollback > 100000) throw conflict(`terminal.scrollback ${t.scrollback} is outside 1000–100000 lines`);
    this.value = next;
    return next;
  }

  /** Answer this module's commands; `undefined` for any other. */
  handle(cmd: string, args: Record<string, unknown>): unknown {
    switch (cmd) {
      case "settings_get":
        return { settings: this.value, notices: [], read_only: false, revision: this.revision } satisfies SettingsView;
      case "settings_set": {
        const settings = this.set((args.patch ?? null) as Json);
        return { revision: ++this.revision, settings } satisfies SavedSettings;
      }
      case "storage_summary":
        return storage();
      case "secret_store_status":
        return this.secretStore();
      case "secret_store_reset":
        // Every stored value is gone: those rows fall back to their next source.
        this.vaultCount = 0;
        this.keys = this.keys.map((r) => ({ ...r, stored: false, source: r.source === "Stored" ? "Missing" : r.source }));
        return this.secretStore();
      case "secret_store_import_keychain":
        return this.secretStore();
      case "provider_keys":
        return this.providerKeys();
      case "provider_key_set":
      case "provider_key_save":
        return this.keyRow(args.key, (r) => ({ ...r, stored: true, source: r.source === "Missing" ? "Stored" : r.source }));
      case "provider_key_remove":
        return this.keyRow(args.key, (r) => ({ ...r, stored: false, source: r.source === "Stored" ? "Missing" : r.source }));
      case "key_add":
        return this.addKey(args);
      case "key_delete":
        return this.deleteKey(args.name);
      case "store_list":
        return this.storeList(args.kind as StoreKind);
      case "store_save":
        (window.__NSB_STORE_SAVES__ ??= []).push({ kind: String(args.kind), input: args.input as EntryInput });
        return this.saveEntry(args.kind as StoreKind, args.input as EntryInput);
      case "store_delete": {
        const ids = Array.isArray(args.ids) ? args.ids.map(String) : [];
        this.entries = this.entries.filter((e) => !ids.includes(e.id));
        return this.storeList(args.kind as StoreKind);
      }
      case "store_import_preview": {
        const exists = (name: string) => (["env", "secret"] as const).filter((k) => this.entries.some((e) => e.kind === k && e.name === name));
        return { path: String(args.path), rows: ENV_FILE_ROWS.map((r) => ({ ...r, exists: exists(r.name) })), skipped: [{ line: 3, reason: "no = sign" }] } satisfies EnvImportPreview;
      }
      case "store_import_apply":
        return this.importEntries(Array.isArray(args.picks) ? (args.picks as EnvImportPick[]) : []);
      case "sandbox_env_get":
        return this.sandboxEnvOf(String(args.name));
      case "sandbox_picks_set":
        return this.setPicks(String(args.name), args.picks as EntryPicks);
      case "sandbox_env_file_set": {
        const name = String(args.name);
        this.sandboxEnv.set(name, { ...(this.sandboxEnv.get(name) ?? { picks: { picked: [], excluded: [] } }), pending: true, envFile: typeof args.path === "string" ? args.path : null });
        return this.sandboxEnvOf(name);
      }
      case "sandbox_recreate": {
        const name = String(args.name);
        const mine = this.sandboxEnv.get(name);
        if (mine) this.sandboxEnv.set(name, { ...mine, pending: false });
        return 1;
      }
      default:
        return undefined;
    }
  }
}
