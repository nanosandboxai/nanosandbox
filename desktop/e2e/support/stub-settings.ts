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
import type { AppEnv } from "../../src/ipc/bindings/AppEnv";
import type { EnvImportPreview } from "../../src/ipc/bindings/EnvImportPreview";
import type { EnvRow } from "../../src/ipc/bindings/EnvRow";
import type { SandboxEnv } from "../../src/ipc/bindings/SandboxEnv";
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
  return { version: 1, defaults: section("defaults"), keys: section("keys"), env: section("env"), secrets: section("secrets"), terminal: section("terminal"), appearance: section("appearance"), shortcuts: {} };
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

/** The Environment page as sketched (names, non-secret values; a secret is masked). */
function envRows(): EnvRow[] {
  return [
    { name: "GITHUB_TOKEN", value: null, secret: true, source: "App", missing: false },
    { name: "NODE_ENV", value: "development", secret: false, source: "App", missing: false },
    { name: "HTTP_PROXY", value: "http://proxy.internal:3128", secret: false, source: "App", missing: false }
  ];
}

/** What the stub's `.env` file holds (env_import_preview; a secret-looking value stays in "Rust"). */
const ENV_FILE_ROWS: EnvImportPreview["rows"] = [
  { line: 1, name: "OPENAI_API_KEY", value: null, secret: true, exists: false },
  { line: 2, name: "NODE_ENV", value: "production", secret: false, exists: true },
  { line: 4, name: "LOG_LEVEL", value: "debug", secret: false, exists: false }
];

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
  private env: EnvRow[] = envRows();
  /** Each sandbox's own variables (sandbox_env_*), and whether they changed since it was created. */
  private sandboxEnv = new Map<string, { own: EnvRow[]; pending: boolean }>([
    ["claude-a3f9c1", { own: [{ name: "RUST_LOG", value: "debug", secret: false, source: "Sandbox", missing: false }], pending: false }]
  ]);

  /** A sandbox the stub created starts with the New sandbox sheet's variables (a secret's value stays in "Rust"). */
  seedSandboxEnv(name: string, vars: readonly { name: string; value: string | null; secret: boolean }[]): void {
    this.sandboxEnv.set(name, { own: vars.map((v) => SettingsStub.sandboxRow(v.name, v.value, v.secret)), pending: false });
  }

  private sandboxEnvOf(name: string): SandboxEnv {
    const mine = this.sandboxEnv.get(name) ?? { own: [], pending: false };
    return { sandbox: name, own: mine.own, inherited: this.env, env_file: null, env_file_error: null, pending: mine.pending, recreate_blocked: null };
  }

  /** sandbox_env_set / _delete / _import_apply: change the sandbox's own rows (a secret's value stays in "Rust"). */
  private editSandboxEnv(name: string, f: (own: EnvRow[]) => EnvRow[]): SandboxEnv {
    const mine = this.sandboxEnv.get(name) ?? { own: [], pending: false };
    this.sandboxEnv.set(name, { own: f(mine.own), pending: true });
    return this.sandboxEnvOf(name);
  }

  private static sandboxRow(name: string, value: unknown, secret: boolean): EnvRow {
    return { name, value: secret ? null : typeof value === "string" ? value : "", secret, source: "Sandbox", missing: false };
  }

  private appEnv(): AppEnv {
    return {
      vars: this.env,
      store: "encrypted secret store",
      import_login_shell: this.value.keys.import_login_shell,
      login_shell: { ran: this.value.keys.import_login_shell, imported: this.value.keys.import_login_shell ? ["OPENROUTER_API_KEY"] : [], error: null }
    };
  }

  /** env_var_set: add or replace (a secret's value is dropped, as the app keeps it in the secret store). */
  private setEnv(args: Record<string, unknown>): AppEnv {
    const name = String(args.name ?? "");
    const secret = args.secret === true;
    const was = this.env.find((r) => r.name === name);
    const value = secret ? null : typeof args.value === "string" ? args.value : (was?.value ?? "");
    const row: EnvRow = { name, value, secret, source: "App", missing: false };
    this.env = was ? this.env.map((r) => (r.name === name ? row : r)) : [...this.env, row];
    return this.appEnv();
  }

  private importEnv(args: Record<string, unknown>): AppEnv {
    const picks = Array.isArray(args.picks) ? (args.picks as { name: string; secret: boolean }[]) : [];
    for (const p of picks) {
      const r = ENV_FILE_ROWS.find((x) => x.name === p.name);
      this.setEnv({ name: p.name, secret: p.secret, value: r?.value ?? "from-file" });
    }
    return this.appEnv();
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
      case "env_vars_get":
        return this.appEnv();
      case "env_var_set":
        return this.setEnv(args);
      case "env_var_delete":
        this.env = this.env.filter((r) => r.name !== args.name);
        return this.appEnv();
      case "env_import_preview": {
        const names = new Set(this.env.map((r) => r.name));
        return { path: String(args.path), rows: ENV_FILE_ROWS.map((r) => ({ ...r, exists: names.has(r.name) })), skipped: [{ line: 3, reason: "no = sign" }] } satisfies EnvImportPreview;
      }
      case "env_import_apply":
        return this.importEnv(args);
      case "sandbox_env_get":
        return this.sandboxEnvOf(String(args.name));
      case "sandbox_env_set": {
        const v = (args.var ?? {}) as { name?: unknown; value?: unknown; secret?: unknown };
        const key = String(v.name ?? "");
        const row = SettingsStub.sandboxRow(key, v.value, v.secret === true);
        return this.editSandboxEnv(String(args.name), (own) => (own.some((r) => r.name === key) ? own.map((r) => (r.name === key ? row : r)) : [...own, row]));
      }
      case "sandbox_env_delete":
        return this.editSandboxEnv(String(args.name), (own) => own.filter((r) => r.name !== args.key));
      case "sandbox_env_file_set":
        return this.sandboxEnvOf(String(args.name));
      case "sandbox_env_import_apply": {
        const picks = Array.isArray(args.picks) ? (args.picks as { name: string; secret: boolean }[]) : [];
        const rows = picks.map((p) => SettingsStub.sandboxRow(p.name, ENV_FILE_ROWS.find((x) => x.name === p.name)?.value ?? "from-file", p.secret));
        return this.editSandboxEnv(String(args.name), (own) => [...own.filter((r) => !rows.some((n) => n.name === r.name)), ...rows]);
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
