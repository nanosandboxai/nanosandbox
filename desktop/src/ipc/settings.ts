// Typed wrappers for the Settings page's IPC (settings.json, provider keys,
// storage). Types come from ts-rs (src/ipc/bindings/).
import { call } from "./client";
import type { Settings } from "./bindings/Settings";
import type { SettingsView } from "./bindings/SettingsView";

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
