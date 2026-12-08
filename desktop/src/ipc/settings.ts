// Typed wrappers for the Settings page's IPC (settings.json, provider keys,
// storage). Types come from ts-rs (src/ipc/bindings/).
import { call } from "./client";
import type { Settings } from "./bindings/Settings";
import type { SettingsView } from "./bindings/SettingsView";
import type { ProviderKeys } from "./bindings/ProviderKeys";
import type { StorageSummary } from "./bindings/StorageSummary";

/** A JSON merge patch: nested fields are optional; `null` resets a value to its default. */
export type Patch<T> = T extends readonly unknown[] ? T : T extends object ? { [K in keyof T]?: Patch<T[K]> | null } : T;

/** What `settings_set` takes (the version is the app's). */
export type SettingsPatch = Patch<Omit<Settings, "version">>;

/** settings.json and what was wrong with the saved file. */
export function settingsGet(): Promise<SettingsView> {
  return call<SettingsView>("settings_get");
}

/** Apply `patch` (validated and saved by the app); returns the new settings. */
export function settingsSet(patch: SettingsPatch): Promise<Settings> {
  return call<Settings>("settings_set", { patch });
}

// ── provider keys (names and sources only; a value only travels to Rust) ──

/** Every provider key the catalog knows: who uses it and where it comes from. */
export function providerKeys(): Promise<ProviderKeys> {
  return call<ProviderKeys>("provider_keys");
}

/** Store `value` for `key` in the OS keychain (sent once, never returned). */
export function providerKeySet(key: string, value: string): Promise<ProviderKeys> {
  return call<ProviderKeys>("provider_key_set", { key, value });
}

/** Copy the value the app already sees (environment / login shell) into the keychain. */
export function providerKeySave(key: string): Promise<ProviderKeys> {
  return call<ProviderKeys>("provider_key_save", { key });
}

/** Remove `key` from the keychain. */
export function providerKeyRemove(key: string): Promise<ProviderKeys> {
  return call<ProviderKeys>("provider_key_remove", { key });
}

// ── storage ──────────────────────────────────────────────────────────────

/** Disk usage under $NANOSB_HOME (the same directories as `/disk`) and the free space. */
export function storageSummary(): Promise<StorageSummary> {
  return call<StorageSummary>("storage_summary");
}
