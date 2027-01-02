// Typed wrappers for the Secrets and Environment stores and what each
// sandbox picks from them (entry_store.rs, env_vars.rs, commands/env.rs).
// Names, Variables and plain values come back; a secret's value only
// travels to Rust (sent once, never returned).
import { call } from "./client";
import type { EntryInput } from "./bindings/EntryInput";
import type { EntryPicks } from "./bindings/EntryPicks";
import type { EnvImportPick } from "./bindings/EnvImportPick";
import type { EnvImportPreview } from "./bindings/EnvImportPreview";
import type { EnvImportResult } from "./bindings/EnvImportResult";
import type { SandboxEnv } from "./bindings/SandboxEnv";
import type { StoreKind } from "./bindings/StoreKind";
import type { StoreList } from "./bindings/StoreList";

// ── store pages (Secrets, Environment) ──────────────────────────────────

export function storeList(kind: StoreKind): Promise<StoreList> {
  return call<StoreList>("store_list", { kind });
}

/** Add (`input.id: null`) or edit an entry; a secret edit with `value: null` keeps the stored value. */
export function storeSave(kind: StoreKind, input: EntryInput): Promise<StoreList> {
  return call<StoreList>("store_save", { kind, input });
}

/** Delete entries; the sandboxes using them lose them at their next recreate. */
export function storeDelete(kind: StoreKind, ids: string[]): Promise<StoreList> {
  return call<StoreList>("store_delete", { kind, ids });
}

/** What importing the `.env` file at `path` would save (secret-looking rows are offered for Secrets, their values stay in Rust). */
export function storeImportPreview(path: string): Promise<EnvImportPreview> {
  return call<EnvImportPreview>("store_import_preview", { path });
}

/** The variables of a `.env` file, name and value, for a form that takes them like typed ones. */
export function envFileVars(path: string): Promise<[string, string][]> {
  return call<[string, string][]>("env_file_vars", { path });
}

/** Import the picked rows of `path`, each into its store (the file is read again in Rust). */
export function storeImportApply(path: string, picks: EnvImportPick[]): Promise<EnvImportResult> {
  return call<EnvImportResult>("store_import_apply", { path, picks });
}

// ── per sandbox ─────────────────────────────────────────────────────────

export function sandboxEnvGet(name: string): Promise<SandboxEnv> {
  return call<SandboxEnv>("sandbox_env_get", { name });
}

/** Set the entries a sandbox picks and the defaults it excludes (applies when it is recreated). */
export function sandboxPicksSet(name: string, picks: EntryPicks): Promise<SandboxEnv> {
  return call<SandboxEnv>("sandbox_picks_set", { name, picks });
}

/** Set (or clear, `null`) a sandbox's env file. */
export function sandboxEnvFileSet(name: string, path: string | null): Promise<SandboxEnv> {
  return call<SandboxEnv>("sandbox_env_file_set", { name, path });
}

/**
 * Recreate a sandbox so its saved variables apply; returns its pane id.
 * `discard`: what only its own disk has and the user gives up, as they were shown it
 * (`RecreateKeeps.loses`); refused when it is something else by now.
 */
export function sandboxRecreate(name: string, discard: string | null = null): Promise<number> {
  return call<number>("sandbox_recreate", discard !== null ? { name, discard } : { name });
}
