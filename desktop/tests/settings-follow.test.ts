// The WebView's settings copy follows saves the core broadcasts on
// `app://settings` (src/settings.ts followSavedSettings): key_add /
// key_delete change keys.custom without going through patchSettings.
import { afterEach, describe, expect, it } from "vitest";
import { emit } from "@tauri-apps/api/event";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import type { Settings } from "../src/ipc/bindings/Settings";
import type { SavedSettings } from "../src/ipc/bindings/SavedSettings";
import { SETTINGS_SAVED_EVENT } from "../src/ipc/settings";
import { defaultSettings, followSavedSettings, onSettings, patchSettings, resetSettingsForTests, settings } from "../src/settings";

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
    await emit(SETTINGS_SAVED_EVENT, { revision: 1, settings: saved } satisfies SavedSettings);
    expect(settings().keys.custom).toEqual([{ name: "MY_API_KEY", agents: ["claude"] }]);
    expect(seen.map((s) => s.keys.custom.length)).toEqual([1]);
    // Unlistened: later saves are not taken.
    unlisten();
    await emit(SETTINGS_SAVED_EVENT, { revision: 2, settings: defaultSettings() } satisfies SavedSettings);
    expect(settings().keys.custom).toHaveLength(1);
    off();
  });

  it("never_goes_back_to_an_older_save_whatever_the_order", async () => {
    const font = (n: number): Settings => ({ ...defaultSettings(), terminal: { ...defaultSettings().terminal, font_size: n } });
    // Two quick saves: 14 (revision 1) then 16 (revision 2). The second's
    // broadcast comes first, then the first save's late response, then the
    // first save's late broadcast.
    let answer: (v: SavedSettings) => void = () => undefined;
    mockIPC(
      (cmd) => {
        if (cmd !== "settings_set") return undefined;
        return new Promise<SavedSettings>((resolve) => (answer = resolve));
      },
      { shouldMockEvents: true }
    );
    const seen: number[] = [];
    const off = onSettings((s) => seen.push(s.terminal.font_size));
    const unlisten = await followSavedSettings();
    const first = patchSettings({ terminal: { font_size: 14 } });
    await emit(SETTINGS_SAVED_EVENT, { revision: 2, settings: font(16) } satisfies SavedSettings);
    expect(settings().terminal.font_size).toBe(16);
    answer({ revision: 1, settings: font(14) });
    // The late response resolves with what is shown, not its older value.
    expect((await first).terminal.font_size).toBe(16);
    await emit(SETTINGS_SAVED_EVENT, { revision: 1, settings: font(14) } satisfies SavedSettings);
    expect(settings().terminal.font_size).toBe(16);
    // The same revision again (response and broadcast of one save) is announced once.
    await emit(SETTINGS_SAVED_EVENT, { revision: 2, settings: font(16) } satisfies SavedSettings);
    expect(seen).toEqual([16]);
    // A newer one is taken.
    await emit(SETTINGS_SAVED_EVENT, { revision: 3, settings: font(18) } satisfies SavedSettings);
    expect(settings().terminal.font_size).toBe(18);
    expect(seen).toEqual([16, 18]);
    unlisten();
    off();
  });
});
