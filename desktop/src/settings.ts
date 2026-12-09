// The app's settings as the WebView sees them: settings.json is owned by the
// Rust core (settings_get / settings_set); this module keeps the current
// value and announces every change with a window `nsb-settings` event so
// terminals, the theme and the New sandbox sheet can follow.
import { errorText } from "./errors";
import type { Settings } from "./ipc/bindings/Settings";
import type { TerminalSettings } from "./ipc/bindings/TerminalSettings";

import type { UnlistenFn } from "@tauri-apps/api/event";
import { onSettingsSaved, settingsGet, settingsSet, type SettingsPatch } from "./ipc/settings";

export const SETTINGS_EVENT = "nsb-settings";

/** The built-in settings (mirror of `Settings::default()` in settings_store.rs). */
export function defaultSettings(): Settings {
  return {
    version: 1,
    defaults: { agent: null, models: {}, cpus: null, memory_mb: null, timeout_secs: null, permissions: null, project: "last_used" },
    keys: { import_login_shell: false, custom: [] },
    env: { vars: [] },
    terminal: { font_size: 12, scrollback: 5000, cursor_style: "block", cursor_blink: true },
    appearance: { theme: "dark", default_layout: "tabs", theme_migrated: false },
    shortcuts: {}
  };
}

let current: Settings = defaultSettings();
let loadNotices: string[] = [];
let readOnly = false;

/** The current settings (the built-ins until {@link loadSettings} ran). */
export function settings(): Settings {
  return current;
}

/** settings.json was saved by a newer Nanosandbox: shown, but changes can't be saved. */
export function settingsReadOnly(): boolean {
  return readOnly;
}

/** What was wrong with the saved settings.json (each value now uses its default). */
export function settingsNotices(): string[] {
  return loadNotices;
}

function announce(): void {
  window.dispatchEvent(new CustomEvent<Settings>(SETTINGS_EVENT, { detail: current }));
}

/** Read settings.json. A failure keeps the built-ins and is returned as a notice. */
export async function loadSettings(): Promise<Settings> {
  try {
    const view = await settingsGet();
    current = view.settings;
    loadNotices = view.notices;
    readOnly = view.read_only;
  } catch (err) {
    loadNotices = [`Could not read the settings, using the built-in ones: ${errorText(err)}`];
    console.warn(`nanosb: ${loadNotices[0]}`);
  }
  announce();
  return current;
}

/** Save `patch` (the app validates it); rejects with the app's error, changing nothing. */
export async function patchSettings(patch: SettingsPatch): Promise<Settings> {
  current = await settingsSet(patch);
  loadNotices = [];
  announce();
  return current;
}

/**
 * Follow every save the core broadcasts (`app://settings`): also the ones
 * this page did not make through {@link patchSettings}, such as Settings →
 * Provider keys' `key_add` / `key_delete` changing `keys.custom`. Each one
 * replaces the current value and is announced. Call once at startup.
 */
export function followSavedSettings(): Promise<UnlistenFn> {
  return onSettingsSaved((s) => {
    current = s;
    loadNotices = [];
    announce();
  });
}

/** Call `cb` on every change; returns the unsubscribe. */
export function onSettings(cb: (s: Settings) => void): () => void {
  const listener = (e: Event) => cb((e as CustomEvent<Settings>).detail);
  window.addEventListener(SETTINGS_EVENT, listener);
  return () => window.removeEventListener(SETTINGS_EVENT, listener);
}

/** For tests: put the module back to the built-ins. */
export function resetSettingsForTests(value: Settings = defaultSettings()): void {
  current = value;
  loadNotices = [];
  readOnly = false;
}

/** xterm options for Settings → Terminal (applied to new and open terminals). */
export function xtermOptions(t: TerminalSettings): { fontSize: number; scrollback: number; cursorStyle: TerminalSettings["cursor_style"]; cursorBlink: boolean } {
  return { fontSize: t.font_size, scrollback: t.scrollback, cursorStyle: t.cursor_style, cursorBlink: t.cursor_blink };
}
