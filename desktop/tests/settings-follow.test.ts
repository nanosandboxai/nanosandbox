// The WebView's settings copy follows saves the core broadcasts on
// `app://settings` (src/settings.ts followSavedSettings): key_add /
// key_delete change keys.custom without going through patchSettings.
import { afterEach, describe, expect, it } from "vitest";
import { emit } from "@tauri-apps/api/event";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import type { Settings } from "../src/ipc/bindings/Settings";
import { SETTINGS_SAVED_EVENT } from "../src/ipc/settings";
import { defaultSettings, followSavedSettings, onSettings, resetSettingsForTests, settings } from "../src/settings";

afterEach(() => {
  clearMocks();
  resetSettingsForTests();
});

describe("followSavedSettings", () => {
  it("takes_and_announces_a_save_made_elsewhere", async () => {
    mockIPC(() => undefined, { shouldMockEvents: true });
    const seen: Settings[] = [];
    const off = onSettings((s) => seen.push(s));
    const unlisten = await followSavedSettings();
    const saved: Settings = { ...defaultSettings(), keys: { import_login_shell: false, custom: [{ name: "MY_API_KEY", agents: ["claude"] }] } };
    await emit(SETTINGS_SAVED_EVENT, saved);
    expect(settings().keys.custom).toEqual([{ name: "MY_API_KEY", agents: ["claude"] }]);
    expect(seen.map((s) => s.keys.custom.length)).toEqual([1]);
    // Unlistened: later saves are not taken.
    unlisten();
    await emit(SETTINGS_SAVED_EVENT, defaultSettings());
    expect(settings().keys.custom).toHaveLength(1);
    off();
  });
});
