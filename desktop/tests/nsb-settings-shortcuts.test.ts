// Settings → Keyboard shortcuts (src/components/nsb-settings-shortcuts.ts):
// rows, rebinding, conflicts, reset and the locked keys.
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Settings } from "../src/ipc/bindings/Settings";
import { clearIpc, savedSettings, settingsView, stubIpc } from "./support/ipc";
import { setPlatform } from "./fixtures";
import "../src/components/nsb-settings-shortcuts";
import "../src/components/nsb-split-button";
import type { NsbSettingsShortcuts } from "../src/components/nsb-settings-shortcuts";
import { defaultSettings, onSettings, patchSettings, resetSettingsForTests, settings } from "../src/settings";
import { ACTIONS, appKey, bindings } from "../src/keymap";
import { keyHint, withHint } from "../src/key-hints";
import { findSettings, visibleSections } from "../src/settings-search";
import type { NsbDialog } from "@nanosandbox/ui/dialog";
import type { NsbRow } from "@nanosandbox/ui/row";
import type { NsbShortcutField } from "@nanosandbox/ui/shortcut-field";

const text = (n: Element | null | undefined) => (n?.textContent ?? "").replace(/\s+/g, " ").trim();

/** settings_get / settings_set; `shortcuts` in a patch replaces the map, like the app. */
function backend(initial: Settings["shortcuts"] = {}): { patches: unknown[] } {
  let value: Settings = { ...defaultSettings(), shortcuts: initial };
  resetSettingsForTests(value);
  const patches: unknown[] = [];
  stubIpc({
    settings_get: () => settingsView(value),
    settings_set: (a) => {
      patches.push(a.patch);
      const p = a.patch as { shortcuts?: Settings["shortcuts"] | null };
      value = { ...value, shortcuts: p.shortcuts ?? {} };
      return savedSettings(value);
    }
  });
  return { patches };
}

let unsubscribe: (() => void) | null = null;

async function mount(): Promise<NsbSettingsShortcuts> {
  const el = document.createElement("nsb-settings-shortcuts");
  el.settings = settings();
  unsubscribe = onSettings((s) => (el.settings = s));
  document.body.append(el);
  await el.updateComplete;
  return el;
}

const rows = (el: NsbSettingsShortcuts) => [...(el.shadowRoot?.querySelectorAll<NsbRow>("nsb-row") ?? [])];
const row = (el: NsbSettingsShortcuts, label: string) => rows(el).find((r) => r.label === label);
const field = (el: NsbSettingsShortcuts, label: string) => row(el, label)?.querySelector<NsbShortcutField>("nsb-shortcut-field") ?? null;
function change(target: Element | null, value: string): void {
  if (!target) throw new Error("no field");
  target.dispatchEvent(new CustomEvent("change", { detail: { value }, bubbles: true, composed: true }));
}
async function settle(el: NsbSettingsShortcuts): Promise<void> {
  for (let i = 0; i < 3; i++) {
    await new Promise((r) => setTimeout(r, 0));
    await el.updateComplete;
  }
}

afterEach(() => {
  unsubscribe?.();
  unsubscribe = null;
  document.body.innerHTML = "";
  clearIpc();
  resetSettingsForTests();
});

describe("keyboard shortcuts section", () => {
  it("lists_every_action_and_the_locked_keys_on_macos", async () => {
    setPlatform("mac");
    backend();
    const el = await mount();
    expect(el.shadowRoot?.querySelector("nsb-section")?.heading).toBe("Keyboard shortcuts");
    expect(rows(el).map((r) => r.label)).toEqual([
      "Select tab 1–9",
      "Next tab",
      "Previous tab",
      "Zoom the focused pane",
      "Hide the focused pane",
      "Kill the focused pane's sandbox",
      "Command palette",
      "Launch agent",
      "Open a project folder",
      "Quit",
      "Minimise the window",
      "Full screen on / off",
      "Command palette (outside a terminal)",
      "More actions (Sandboxes drawer)"
    ]);
    expect(rows(el).map((r) => r.querySelector<NsbShortcutField>("nsb-shortcut-field")?.value)).toEqual([
      "Meta+Digit",
      "Meta+Shift+BracketRight",
      "Meta+Shift+BracketLeft",
      "Meta+Enter",
      "Meta+KeyW",
      "Meta+Shift+KeyK",
      "Meta+KeyK",
      "Meta+KeyN",
      "Meta+KeyO",
      "Meta+KeyQ",
      "Meta+KeyM",
      "Meta+Ctrl+KeyF",
      "Slash",
      "Meta+Period"
    ]);
    expect(field(el, "Select tab 1–9")?.digits).toBe(true);
    expect(field(el, "Launch agent")?.mac).toBe(true);
    expect(row(el, "Next tab")?.help).toBe("Also ⌃Tab");
    // Locked: a disabled field and a lock that says why.
    const minimise = row(el, "Minimise the window");
    expect(minimise?.querySelector<NsbShortcutField>("nsb-shortcut-field")?.disabled).toBe(true);
    expect(minimise?.querySelector(".end[role=img]")?.getAttribute("title")).toBe("Owned by the macOS menu (Window → Minimize)");
    expect(minimise?.querySelector(".end svg")).not.toBeNull();
    // Nothing differs from the defaults: no Reset buttons, Reset all disabled.
    expect(el.shadowRoot?.querySelectorAll("button.ib")).toHaveLength(0);
    expect(el.shadowRoot?.querySelector<HTMLElement & { disabled: boolean }>('nsb-button[slot="actions"]')?.disabled).toBe(true);
  });

  it("linux_rows_rebind_minimise_and_full_screen", async () => {
    setPlatform("linux");
    backend();
    const el = await mount();
    expect(field(el, "Minimise the window")?.value).toBe("Ctrl+Shift+KeyM");
    expect(field(el, "Minimise the window")?.disabled).toBe(false);
    expect(field(el, "Quit")?.value).toBe("Ctrl+KeyQ");
    expect(field(el, "Command palette")?.value).toBe("Ctrl+Shift+KeyP");
    expect(row(el, "Next tab")?.help).toBe("Also Ctrl+Shift+PageDown");
    expect(rows(el).filter((r) => r.querySelector("[role=img]")).map((r) => r.label)).toEqual(["Quit", "Command palette (outside a terminal)", "More actions (Sandboxes drawer)"]);
  });

  it("windows_minimise_row_is_unbound_and_hints_win_down", async () => {
    setPlatform("windows");
    backend();
    const el = await mount();
    expect(field(el, "Minimise the window")?.value).toBe("");
    expect(row(el, "Minimise the window")?.help).toBe("Win+Down also minimises the window");
    expect(field(el, "Full screen on / off")?.value).toBe("F11");
    setPlatform("linux");
  });

  it("linux_minimise_row_has_no_win_down_hint", async () => {
    setPlatform("linux");
    backend();
    const el = await mount();
    expect(row(el, "Minimise the window")?.help).toBeFalsy();
  });

  it("rebinds_live_and_resets_a_row", async () => {
    setPlatform("mac");
    const b = backend();
    const el = await mount();
    const n = { metaKey: true, ctrlKey: false, altKey: false, key: "n", code: "KeyN" };
    change(field(el, "Launch agent"), "Meta+Shift+KeyN");
    await settle(el);
    expect(b.patches).toEqual([{ shortcuts: { "new-sandbox": "Meta+Shift+KeyN" } }]);
    // The shell reads the effective map from settings(): at once, no restart.
    expect(appKey({ ...n, shiftKey: true }, true, settings().shortcuts)).toEqual({ kind: "newAgent" });
    expect(appKey({ ...n, shiftKey: false }, true, settings().shortcuts)).toBeNull();
    const reset = row(el, "Launch agent")?.querySelector<HTMLButtonElement>("button.ib");
    expect(reset?.getAttribute("aria-label")).toBe("Reset Launch agent");
    expect(reset?.title).toBe("Reset to ⌘N");
    reset?.click();
    await settle(el);
    expect(b.patches[1]).toEqual({ shortcuts: {} });
    expect(field(el, "Launch agent")?.value).toBe("Meta+KeyN");
    // Backspace in the field: unbound (null), not reset.
    change(field(el, "Hide the focused pane"), "");
    await settle(el);
    expect(b.patches[2]).toEqual({ shortcuts: { hide: null } });
    expect(field(el, "Hide the focused pane")?.value).toBe("");
  });

  it("asks_before_taking_another_actions_combo", async () => {
    setPlatform("mac");
    const b = backend();
    const el = await mount();
    change(field(el, "Launch agent"), "Meta+KeyK");
    await settle(el);
    expect(b.patches).toEqual([]);
    expect(text(row(el, "Launch agent")?.querySelector('[role="alert"]'))).toBe("Already used by Command palette.");
    expect(field(el, "Launch agent")?.value).toBe("Meta+KeyK");
    // Cancel: nothing changes.
    const buttons = () => [...(row(el, "Launch agent")?.querySelectorAll<HTMLElement>("nsb-button") ?? [])];
    buttons()
      .find((x) => text(x) === "Cancel")
      ?.click();
    await settle(el);
    expect(field(el, "Launch agent")?.value).toBe("Meta+KeyN");
    expect(row(el, "Launch agent")?.querySelector('[role="alert"]')).toBeNull();
    // Use here: the palette loses ⌘K (never two actions on one combo).
    change(field(el, "Launch agent"), "Meta+KeyK");
    await settle(el);
    buttons()
      .find((x) => text(x) === "Use here")
      ?.click();
    await settle(el);
    expect(b.patches).toEqual([{ shortcuts: { "new-sandbox": "Meta+KeyK", palette: null } }]);
    expect(field(el, "Command palette")?.value).toBe("");
    // A two-key action keeps its other default when one is taken.
    change(field(el, "Open a project folder"), "Ctrl+Tab");
    await settle(el);
    expect(text(row(el, "Open a project folder")?.querySelector('[role="alert"]'))).toBe("Already used by Next tab.");
    [...(row(el, "Open a project folder")?.querySelectorAll<HTMLElement>("nsb-button") ?? [])].find((x) => text(x) === "Use here")?.click();
    await settle(el);
    expect(b.patches[1]).toEqual({ shortcuts: { "new-sandbox": "Meta+KeyK", palette: null, "next-tab": "Meta+Shift+BracketRight", "open-folder": "Ctrl+Tab" } });
  });

  it("reset_goes_through_the_conflict_check", async () => {
    setPlatform("mac");
    const b = backend();
    const el = await mount();
    const buttons = (label: string) => [...(row(el, label)?.querySelectorAll<HTMLElement>("nsb-button") ?? [])];
    // The palette takes ⌘N (Use here): New sandbox is left unbound.
    change(field(el, "Command palette"), "Meta+KeyN");
    await settle(el);
    buttons("Command palette").find((x) => text(x) === "Use here")?.click();
    await settle(el);
    expect(b.patches).toEqual([{ shortcuts: { palette: "Meta+KeyN", "new-sandbox": null } }]);
    // Reset New sandbox: ⌘N is the palette's now, so it asks first.
    row(el, "Launch agent")?.querySelector<HTMLButtonElement>("button.ib")?.click();
    await settle(el);
    expect(b.patches).toHaveLength(1);
    expect(text(row(el, "Launch agent")?.querySelector('[role="alert"]'))).toBe("Already used by Command palette.");
    expect(field(el, "Launch agent")?.value).toBe("Meta+KeyN");
    buttons("Launch agent").find((x) => text(x) === "Cancel")?.click();
    await settle(el);
    expect(field(el, "Launch agent")?.value).toBe("");
    // Use here: New sandbox gets ⌘N back, the palette loses it.
    row(el, "Launch agent")?.querySelector<HTMLButtonElement>("button.ib")?.click();
    await settle(el);
    buttons("Launch agent").find((x) => text(x) === "Use here")?.click();
    await settle(el);
    expect(b.patches[1]).toEqual({ shortcuts: { palette: null } });
    expect([field(el, "Launch agent")?.value, field(el, "Command palette")?.value]).toEqual(["Meta+KeyN", ""]);
    // Reset all can never collide: the defaults are distinct.
    expect(new Set(ACTIONS.flatMap((a) => bindings(a.id, true))).size).toBe(ACTIONS.flatMap((a) => bindings(a.id, true)).length);
  });

  it("ignores_a_second_save_while_one_is_under_way", async () => {
    setPlatform("mac");
    let release: () => void = () => undefined;
    const patches: unknown[] = [];
    resetSettingsForTests({ ...defaultSettings(), shortcuts: {} });
    stubIpc({
      settings_get: () => settingsView(settings()),
      settings_set: (a) => {
        patches.push(a.patch);
        return new Promise((resolve) => {
          release = () => resolve(savedSettings({ ...defaultSettings(), shortcuts: (a.patch as { shortcuts: Settings["shortcuts"] }).shortcuts }));
        });
      }
    });
    const el = await mount();
    change(field(el, "Launch agent"), "Meta+Shift+KeyN");
    await settle(el);
    expect(el.saving).toBe(true);
    expect(field(el, "Hide the focused pane")?.disabled).toBe(true);
    change(field(el, "Hide the focused pane"), "Meta+Shift+KeyW");
    await settle(el);
    expect(patches).toHaveLength(1);
    release();
    await settle(el);
    expect(el.saving).toBe(false);
    expect(field(el, "Hide the focused pane")?.disabled).toBe(false);
  });

  it("select_tab_row_binds_all_nine_digits", async () => {
    setPlatform("mac");
    const b = backend();
    const el = await mount();
    const f = field(el, "Select tab 1–9");
    expect(f?.check?.("Meta+Alt+Digit")).toBe("");
    expect(f?.check?.("Ctrl+Digit")).toBe("");
    change(f, "Meta+Alt+Digit");
    await settle(el);
    const map = Object.fromEntries([1, 2, 3, 4, 5, 6, 7, 8, 9].map((n) => [`focus-${n}`, `Meta+Alt+Digit${n}`]));
    expect(b.patches).toEqual([{ shortcuts: map }]);
    expect(appKey({ metaKey: true, altKey: true, ctrlKey: false, shiftKey: false, key: "¡", code: "Digit3" }, true, settings().shortcuts)).toEqual({ kind: "focus", index: 2 });
    expect(appKey({ metaKey: true, altKey: false, ctrlKey: false, shiftKey: false, key: "3", code: "Digit3" }, true, settings().shortcuts)).toBeNull();
    expect(field(el, "Select tab 1–9")?.value).toBe("Meta+Alt+Digit");
  });

  it("refuses_terminal_and_locked_keys_in_the_recorder", async () => {
    setPlatform("mac");
    backend();
    const el = await mount();
    const check = field(el, "Launch agent")?.check;
    expect(check?.("Ctrl+KeyC")).toBe("The terminal needs that key");
    expect(check?.("Meta+KeyQ")).toBe("Quits the app on every platform");
    expect(check?.("Meta+KeyM")).toBe("Owned by the macOS menu (Window → Minimize)");
    expect(check?.("Meta+KeyC")).toBe("Used by the macOS menu (Copy)");
    expect(check?.("Meta+Alt+KeyH")).toBe("Used by the macOS menu (Hide Others)");
    expect(check?.("Shift+KeyK")).toBe("Add ⌘ or ⌃ (or use F1–F12)");
    expect(check?.("Alt+Tab")).toBe("Tab needs Ctrl");
    expect(check?.("F6")).toBe("");
    expect(check?.("Meta+Shift+KeyN")).toBe("");
  });

  it("linux_recorder_keeps_readline_keys_for_the_terminal", async () => {
    setPlatform("linux");
    const b = backend();
    const el = await mount();
    const f = field(el, "Hide the focused pane");
    const box = f?.shadowRoot?.querySelector<HTMLElement>('[role="button"]');
    if (!f || !box) throw new Error("no field");
    box.click();
    await f.updateComplete;
    box.dispatchEvent(new KeyboardEvent("keydown", { key: "w", code: "KeyW", ctrlKey: true, bubbles: true, composed: true, cancelable: true }));
    await f.updateComplete;
    // Refused with the reason shown; recording goes on, nothing saved.
    expect(f.recording).toBe(true);
    expect(box.textContent).toContain("Ctrl+letter is the terminal's; add Shift or Alt");
    expect(b.patches).toEqual([]);
    for (const k of ["a", "e", "u", "k"]) expect(f.check?.(`Ctrl+Key${k.toUpperCase()}`), k).toMatch(/^Ctrl\+letter is the terminal/);
    // With Shift (or Alt) it is the app's.
    box.dispatchEvent(new KeyboardEvent("keydown", { key: "E", code: "KeyE", ctrlKey: true, shiftKey: true, bubbles: true, composed: true, cancelable: true }));
    await settle(el);
    expect(b.patches).toEqual([{ shortcuts: { hide: "Ctrl+Shift+KeyE" } }]);
  });

  it("reset_all_asks_and_keeps_unknown_ids", async () => {
    setPlatform("mac");
    const b = backend({ "new-sandbox": "Meta+Shift+KeyN", teleport: "Meta+KeyT" });
    const el = await mount();
    const resetAll = el.shadowRoot?.querySelector<HTMLElement & { disabled: boolean }>('nsb-button[slot="actions"]');
    expect(resetAll?.disabled).toBe(false);
    resetAll?.click();
    await settle(el);
    const dialog = el.shadowRoot?.querySelector<NsbDialog>("nsb-dialog");
    expect(dialog?.open).toBe(true);
    dialog?.dispatchEvent(new CustomEvent("close", { detail: { value: "confirm" } }));
    await vi.waitFor(() => expect(b.patches).toEqual([{ shortcuts: { teleport: "Meta+KeyT" } }]));
    await settle(el);
    expect(field(el, "Launch agent")?.value).toBe("Meta+KeyN");
  });

  it("hints_follow_the_users_binding", async () => {
    setPlatform("mac");
    backend({ "new-sandbox": "Meta+Shift+KeyN", hide: null });
    expect(keyHint("new-sandbox", "⌘N")).toBe("⇧⌘N");
    expect(keyHint("open-folder", "⌘O")).toBe("⌘O");
    expect(withHint("Hide", keyHint("hide", "⌘W"))).toBe("Hide");
    expect(withHint("Zoom", keyHint("zoom", "⌘⏎"))).toBe("Zoom (⌘⏎)");
  });

  it("hints_rerender_when_the_shortcuts_change", async () => {
    setPlatform("mac");
    backend();
    const btn = document.createElement("nsb-split-button");
    document.body.append(btn);
    await btn.updateComplete;
    const title = () => btn.shadowRoot?.querySelector("button.main")?.getAttribute("title");
    expect(title()).toBe("Launch agent (⌘N)");
    await patchSettings({ shortcuts: { "new-sandbox": "Meta+Shift+KeyJ" } });
    await btn.updateComplete;
    expect(title()).toBe("Launch agent (⇧⌘J)");
    // Unbound: the hint goes.
    await patchSettings({ shortcuts: { "new-sandbox": null } });
    await btn.updateComplete;
    expect(title()).toBe("Launch agent");
    // Disconnected: it stops listening.
    btn.remove();
    const update = vi.spyOn(btn, "requestUpdate");
    await patchSettings({ shortcuts: {} });
    expect(update).not.toHaveBeenCalled();
    // Another setting changing does not re-render it.
    document.body.append(btn);
    await btn.updateComplete;
    update.mockClear();
    await patchSettings({ terminal: { font_size: 14 } });
    expect(update).not.toHaveBeenCalled();
  });

  it("find_a_setting_finds_the_section", () => {
    expect(visibleSections("hotkey").map((s) => s.key)).toEqual(["shortcuts"]);
    expect(findSettings("keyboard").map((e) => [e.section, e.label])[0]).toEqual(["shortcuts", "Keyboard shortcuts"]);
    // About's "Install when I quit" matches too; the shortcut comes first.
    expect(findSettings("quit").map((e) => e.label)).toEqual(["Quit", "Install when I quit"]);
  });
});
