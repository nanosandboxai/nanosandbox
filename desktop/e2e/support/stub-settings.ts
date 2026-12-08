// Test-only stub of settings.json (settings_get / settings_set) for the
// Settings page and the New sandbox sheet (see ipc-stub.ts). Like the app's
// Rust core it applies a JSON merge patch and rejects out-of-range values.
import type { ApiError } from "../../src/ipc/bindings/ApiError";
import type { Settings } from "../../src/ipc/bindings/Settings";
import type { SettingsView } from "../../src/ipc/bindings/SettingsView";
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
  return { version: 1, defaults: section("defaults"), keys: section("keys"), terminal: section("terminal"), appearance: section("appearance") };
}

function conflict(message: string): ApiError {
  return { code: "Conflict", message };
}

export class SettingsStub {
  private value: Settings;

  constructor(initial: Partial<Settings> = {}) {
    this.value = { ...defaultSettings(), ...initial };
  }

  private set(patch: Json): Settings {
    if (!isObject(patch)) throw conflict("a settings patch must be a JSON object");
    const next = withDefaults(merge(this.value as unknown as Json, patch));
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
        return { settings: this.value, notices: [] } satisfies SettingsView;
      case "settings_set":
        return this.set((args.patch ?? null) as Json);
      default:
        return undefined;
    }
  }
}
