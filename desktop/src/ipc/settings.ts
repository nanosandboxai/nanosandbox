// Typed wrappers for the Settings page's IPC (settings.json, provider keys,
// storage). Types come from ts-rs (src/ipc/bindings/).
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { call } from "./client";
import type { Settings } from "./bindings/Settings";
import type { SavedSettings } from "./bindings/SavedSettings";
import type { SettingsView } from "./bindings/SettingsView";
import type { ProviderKeys } from "./bindings/ProviderKeys";
import type { SecretStoreStatus } from "./bindings/SecretStoreStatus";
import type { StorageSummary } from "./bindings/StorageSummary";

/** A JSON merge patch: nested fields are optional; `null` resets a value to its default. */
export type Patch<T> = T extends readonly unknown[] ? T : T extends object ? { [K in keyof T]?: Patch<T[K]> | null } : T;

/** What `settings_set` takes (the version is the app's). */
export type SettingsPatch = Patch<Omit<Settings, "version">>;

/** settings.json and what was wrong with the saved file. */
export function settingsGet(): Promise<SettingsView> {
  return call<SettingsView>("settings_get");
}

/** Apply `patch` (validated and saved by the app); returns the new settings and their revision. */
export function settingsSet(patch: SettingsPatch): Promise<SavedSettings> {
  return call<SavedSettings>("settings_set", { patch });
}

/** Broadcast by the core after every saved change (prefs.rs `SETTINGS_EVENT`). */
export const SETTINGS_SAVED_EVENT = "app://settings";

/** Call `cb` with the settings the core saved (`settings_set`, `key_add`, `key_delete`) and their revision. */
export function onSettingsSaved(cb: (s: SavedSettings) => void): Promise<UnlistenFn> {
  return listen<SavedSettings>(SETTINGS_SAVED_EVENT, (event) => cb(event.payload));
}

// ── provider keys (names and sources only; a value only travels to Rust) ──

/** The listed provider keys (common, set, added) and the catalog's names for Add key. */
export function providerKeys(): Promise<ProviderKeys> {
  return call<ProviderKeys>("provider_keys");
}

/** Store `value` for `key` in the encrypted secret store (sent once, never returned). */
export function providerKeySet(key: string, value: string): Promise<ProviderKeys> {
  return call<ProviderKeys>("provider_key_set", { key, value });
}

/** Copy the value the app already sees (environment / login shell) into the secret store. */
export function providerKeySave(key: string): Promise<ProviderKeys> {
  return call<ProviderKeys>("provider_key_save", { key });
}

/** Remove `key` from the secret store. */
export function providerKeyRemove(key: string): Promise<ProviderKeys> {
  return call<ProviderKeys>("provider_key_remove", { key });
}

/**
 * Add a provider key: its name and agents (empty = every agent; a catalog
 * key goes to the agents that accept it) are saved in settings.json, the
 * optional `value` only in the secret store (sent once, never returned).
 */
export function keyAdd(name: string, agents: string[], value: string | null): Promise<ProviderKeys> {
  return call<ProviderKeys>("key_add", { name, agents, value });
}

/** Delete `name`'s stored value and, for an added key, its row. */
export function keyDelete(name: string): Promise<ProviderKeys> {
  return call<ProviderKeys>("key_delete", { name });
}

// ── secret store (paths, names and counts only) ──────────────────────────

/** The encrypted secret store: where it is, whether it can be read, the last Keychain import. */
export function secretStoreStatus(): Promise<SecretStoreStatus> {
  return call<SecretStoreStatus>("secret_store_status");
}

/** Delete the vault and its key: every stored provider key and secret is gone. */
export function secretStoreReset(): Promise<SecretStoreStatus> {
  return call<SecretStoreStatus>("secret_store_reset");
}

/** Import what earlier versions kept in the OS keychain (the retry). */
export function secretStoreImportKeychain(): Promise<SecretStoreStatus> {
  return call<SecretStoreStatus>("secret_store_import_keychain");
}

// ── storage ──────────────────────────────────────────────────────────────

/** Disk usage under $NANOSB_HOME (the same directories as `/disk`) and the free space. */
export function storageSummary(): Promise<StorageSummary> {
  return call<StorageSummary>("storage_summary");
}
