// The data-driven keymap (src/keymap.ts): defaults behave exactly like the
// hard-coded keymap before custom shortcuts, plus overrides, unbound
// actions, conflicts and the keys a user may not bind. Pure, no DOM.
import { describe, expect, it } from "vitest";
import { ACTIONS, MAC_MENU_KEYS, READLINE_REASON, appKey, bindings, comboOf, conflictOf, lockedKeys, refusal, type AppKey } from "../src/keymap";
import { readFileSync } from "node:fs";

const read = (rel: string) => readFileSync(new URL(rel, import.meta.url), "utf8");
const libRs = read("../src-tauri/src/lib.rs");
const desktopDoc = read("../../docs/desktop.md");

type Keys = Pick<KeyboardEvent, "metaKey" | "ctrlKey" | "shiftKey" | "altKey" | "key"> & { code?: string };

/** The keymap as it was hard-coded before Task 30 (the reference for "no overrides"). */
function legacyAppKey(e: Keys, mac: boolean): AppKey | null {
  const modHeld = mac ? e.metaKey && !e.ctrlKey : e.ctrlKey && e.shiftKey && !e.metaKey;
  if (e.key === "Tab" && e.ctrlKey && !e.metaKey && !e.altKey) return { kind: "tab", step: e.shiftKey ? -1 : 1 };
  if (!modHeld || e.altKey) return null;
  const key = e.key.toLowerCase();
  const m = /^Digit([1-9])$/.exec(e.code ?? "") ?? /^([1-9])$/.exec(e.key);
  const n = m ? Number(m[1]) : null;
  if (mac) {
    if (e.shiftKey && (e.code === "BracketRight" || e.key === "}" || e.key === "]")) return { kind: "tab", step: 1 };
    if (e.shiftKey && (e.code === "BracketLeft" || e.key === "{" || e.key === "[")) return { kind: "tab", step: -1 };
    if (!e.shiftKey && n !== null) return { kind: "focus", index: n - 1 };
    if (!e.shiftKey && key === "enter") return { kind: "zoom" };
    if (!e.shiftKey && key === "w") return { kind: "hide" };
    if (e.shiftKey && key === "k") return { kind: "kill" };
    if (!e.shiftKey && key === "k") return { kind: "palette" };
    if (!e.shiftKey && key === "n") return { kind: "newAgent" };
    if (!e.shiftKey && key === "o") return { kind: "openFolder" };
    return null;
  }
  if (n !== null) return { kind: "focus", index: n - 1 };
  if (key === "pagedown") return { kind: "tab", step: 1 };
  if (key === "pageup") return { kind: "tab", step: -1 };
  if (key === "enter") return { kind: "zoom" };
  if (key === "w") return { kind: "hide" };
  if (key === "k") return { kind: "kill" };
  if (key === "p") return { kind: "palette" };
  if (key === "n") return { kind: "newAgent" };
  if (key === "o") return { kind: "openFolder" };
  if (key === "m") return { kind: "minimize" };
  if (key === "f") return { kind: "fullscreen" };
  return null;
}

/** Key presses as a browser reports them (key + code; Shift changes the key, not the code). */
const PRESSES: { key: string; shifted: string; code: string }[] = [
  ..."abcdefghijklmnopqrstuvwxyz".split("").map((c) => ({ key: c, shifted: c.toUpperCase(), code: `Key${c.toUpperCase()}` })),
  ..."0123456789".split("").map((d, i) => ({ key: d, shifted: ")!@#$%^&*("[i] ?? d, code: `Digit${d}` })),
  { key: "]", shifted: "}", code: "BracketRight" },
  { key: "[", shifted: "{", code: "BracketLeft" },
  { key: "Enter", shifted: "Enter", code: "Enter" },
  { key: "Tab", shifted: "Tab", code: "Tab" },
  { key: "PageDown", shifted: "PageDown", code: "PageDown" },
  { key: "PageUp", shifted: "PageUp", code: "PageUp" },
  { key: "/", shifted: "?", code: "Slash" },
  { key: "Escape", shifted: "Escape", code: "Escape" },
  { key: "F5", shifted: "F5", code: "F5" }
];

describe("data-driven keymap", () => {
  it("defaults_match_the_old_keymap_for_every_key_and_modifier_set", () => {
    let compared = 0;
    for (const mac of [true, false]) {
      for (let mask = 0; mask < 16; mask++) {
        const [metaKey, ctrlKey, altKey, shiftKey] = [1, 2, 4, 8].map((b) => (mask & b) !== 0);
        for (const p of PRESSES) {
          const key = shiftKey ? p.shifted : p.key;
          // With the code (a real browser) and without it (synthetic events, as the old tests sent).
          for (const e of [{ metaKey, ctrlKey, altKey, shiftKey, key, code: p.code }, { metaKey, ctrlKey, altKey, shiftKey, key }]) {
            expect(appKey(e, mac), `${mac ? "mac" : "linux"} ${JSON.stringify(e)}`).toEqual(legacyAppKey(e, mac));
            compared++;
          }
        }
      }
    }
    expect(compared).toBe(2 * 16 * PRESSES.length * 2);
  });

  it("canonical_combos_use_the_code", () => {
    expect(comboOf({ metaKey: true, ctrlKey: true, altKey: true, shiftKey: true, key: "K", code: "KeyK" })).toBe("Meta+Ctrl+Alt+Shift+KeyK");
    // Shift+1 is "!" but its code is Digit1: digits and punctuation are physical.
    expect(comboOf({ metaKey: false, ctrlKey: true, altKey: false, shiftKey: true, key: "!", code: "Digit1" })).toBe("Ctrl+Shift+Digit1");
    // A letter is the one the layout types (QWERTZ: the KeyY position types "z").
    expect(comboOf({ metaKey: true, ctrlKey: false, altKey: false, shiftKey: false, key: "z", code: "KeyY" })).toBe("Meta+KeyZ");
    // No ASCII letter typed (another script, ⌥ on macOS): the physical code.
    expect(comboOf({ metaKey: true, ctrlKey: false, altKey: false, shiftKey: false, key: "ц", code: "KeyW" })).toBe("Meta+KeyW");
    expect(comboOf({ metaKey: true, ctrlKey: false, altKey: true, shiftKey: false, key: "˚", code: "KeyK" })).toBe("Meta+Alt+KeyK");
    expect(comboOf({ metaKey: true, ctrlKey: false, altKey: false, shiftKey: false, key: "1", code: "Numpad1" })).toBe("Meta+Digit1");
    expect(comboOf({ metaKey: true, ctrlKey: false, altKey: false, shiftKey: false, key: "Meta", code: "MetaLeft" })).toBeNull();
  });

  it("letters_follow_the_layout_digits_and_punctuation_stay_physical", () => {
    const e = (init: Partial<Keys>): Keys => ({ metaKey: false, ctrlKey: false, altKey: false, shiftKey: false, key: "", ...init });
    // AZERTY: "w" sits on the KeyZ position, "z" on KeyW.
    expect(appKey(e({ metaKey: true, key: "w", code: "KeyZ" }), true)).toEqual({ kind: "hide" });
    expect(appKey(e({ metaKey: true, key: "z", code: "KeyW" }), true)).toBeNull();
    expect(appKey(e({ ctrlKey: true, shiftKey: true, key: "W", code: "KeyZ" }), false)).toEqual({ kind: "hide" });
    // AZERTY ⌘1 types "&" (unshifted) on Digit1: still tab 1.
    expect(appKey(e({ metaKey: true, key: "&", code: "Digit1" }), true)).toEqual({ kind: "focus", index: 0 });
    // Dvorak: "k" on KeyV, "n" on KeyL, "o" on KeyS; the KeyK position types "t".
    expect(appKey(e({ metaKey: true, key: "k", code: "KeyV" }), true)).toEqual({ kind: "palette" });
    expect(appKey(e({ metaKey: true, key: "n", code: "KeyL" }), true)).toEqual({ kind: "newAgent" });
    expect(appKey(e({ metaKey: true, key: "o", code: "KeyS" }), true)).toEqual({ kind: "openFolder" });
    expect(appKey(e({ metaKey: true, key: "t", code: "KeyK" }), true)).toBeNull();
    // Punctuation stays physical: on Dvorak the BracketRight position types "+" with Shift.
    expect(appKey(e({ metaKey: true, shiftKey: true, key: "+", code: "BracketRight" }), true)).toEqual({ kind: "tab", step: 1 });
    // A user binding of a letter follows the layout too.
    expect(appKey(e({ metaKey: true, shiftKey: true, key: "J", code: "KeyC" }), true, { kill: "Meta+Shift+KeyJ" })).toEqual({ kind: "kill" });
  });

  it("refuses_the_macos_menu_keys_by_the_typed_letter", () => {
    // ⌘ + the key that types "v" is Paste whatever its position (Dvorak: KeyPeriod, AZERTY: KeyV).
    for (const code of ["KeyV", "Period", "KeyK"]) {
      const combo = comboOf({ metaKey: true, ctrlKey: false, altKey: false, shiftKey: false, key: "v", code });
      expect(combo).toBe("Meta+KeyV");
      expect(refusal(combo ?? "", true), code).toBe("Used by the macOS menu (Paste)");
    }
    // AZERTY: the KeyQ position types "a" (Select All), KeyA types "q" (Quit, locked).
    expect(refusal(comboOf({ metaKey: true, ctrlKey: false, altKey: false, shiftKey: false, key: "a", code: "KeyQ" }) ?? "", true)).toBe("Used by the macOS menu (Select All)");
    expect(refusal(comboOf({ metaKey: true, ctrlKey: false, altKey: false, shiftKey: false, key: "q", code: "KeyA" }) ?? "", true)).toBe("Quits the app on every platform");
  });

  it("overrides_replace_and_unbind", () => {
    const e = (init: Partial<Keys>): Keys => ({ metaKey: false, ctrlKey: false, altKey: false, shiftKey: false, key: "", ...init });
    const o = { "new-sandbox": "Meta+Shift+KeyN", palette: null, kill: "F6", "next-tab": "Meta+Alt+ArrowRight" };
    expect(appKey(e({ metaKey: true, shiftKey: true, key: "N", code: "KeyN" }), true, o)).toEqual({ kind: "newAgent" });
    expect(appKey(e({ metaKey: true, key: "n", code: "KeyN" }), true, o)).toBeNull();
    // Unbound: ⌘K no longer opens the palette.
    expect(appKey(e({ metaKey: true, key: "k", code: "KeyK" }), true, o)).toBeNull();
    expect(appKey(e({ key: "F6", code: "F6" }), true, o)).toEqual({ kind: "kill" });
    expect(appKey(e({ metaKey: true, shiftKey: true, key: "K", code: "KeyK" }), true, o)).toBeNull();
    // An override replaces all of an action's defaults (⌘⇧] and Ctrl+Tab).
    expect(appKey(e({ metaKey: true, altKey: true, key: "ArrowRight", code: "ArrowRight" }), true, o)).toEqual({ kind: "tab", step: 1 });
    expect(appKey(e({ ctrlKey: true, key: "Tab", code: "Tab" }), true, o)).toBeNull();
    expect(bindings("next-tab", true, {})).toEqual(["Meta+Shift+BracketRight", "Ctrl+Tab"]);
    // Unknown ids are ignored; other actions keep their defaults.
    expect(appKey(e({ metaKey: true, key: "w", code: "KeyW" }), true, { teleport: "Meta+KeyW" })).toEqual({ kind: "hide" });
  });

  it("never_lets_an_override_take_a_refused_or_menu_key", () => {
    const e = (init: Partial<Keys>): Keys => ({ metaKey: false, ctrlKey: false, altKey: false, shiftKey: false, key: "", ...init });
    // A hand-edited file binding Ctrl+C or ⌘Q falls back to the default.
    expect(appKey(e({ ctrlKey: true, key: "c", code: "KeyC" }), true, { kill: "Ctrl+KeyC" })).toBeNull();
    expect(bindings("kill", true, { kill: "Ctrl+KeyC" })).toEqual(["Meta+Shift+KeyK"]);
    expect(bindings("palette", false, { palette: "Ctrl+KeyQ" })).toEqual(["Ctrl+Shift+KeyP"]);
    // macOS: the menu owns minimise / full screen, overrides or not.
    expect(bindings("minimize", true, { minimize: "Meta+Shift+KeyM" })).toEqual([]);
    expect(bindings("minimize", false, { minimize: "Ctrl+Alt+KeyM" })).toEqual(["Ctrl+Alt+KeyM"]);
  });

  it("refuses_combos_a_user_may_not_bind", () => {
    for (const mac of [true, false]) {
      for (const b of ["Ctrl+KeyC", "Ctrl+KeyD", "Ctrl+KeyZ", "Ctrl+KeyL", "Ctrl+KeyR"]) expect(refusal(b, mac), b).toBe("The terminal needs that key");
      expect(refusal("KeyK", mac)).not.toBe("");
      expect(refusal("Shift+KeyK", mac)).not.toBe("");
      expect(refusal("Alt+Tab", mac)).toBe("Tab needs Ctrl");
      expect(refusal("Meta+Tab", mac)).toBe("Tab needs Ctrl");
      expect(refusal("Slash", mac)).toBe("Typing / outside a terminal or text field opens the palette");
      expect(refusal("F1", mac)).toBe("");
      expect(refusal("Shift+F12", mac)).toBe("");
      expect(refusal("Ctrl+Shift+KeyC", mac)).toBe("");
      expect(refusal("Ctrl+Tab", mac)).toBe("");
    }
    // Linux: plain Ctrl+<letter> is readline's (Ctrl+W, A, E, U, K …); with Shift or Alt it is free.
    for (const b of ["Ctrl+KeyW", "Ctrl+KeyA", "Ctrl+KeyE", "Ctrl+KeyU", "Ctrl+KeyK", "Meta+Ctrl+KeyN"]) {
      expect(refusal(b, false), b).toBe(READLINE_REASON);
      expect(bindings("kill", false, { kill: b }), b).toEqual(["Ctrl+Shift+KeyK"]);
    }
    for (const b of ["Ctrl+Shift+KeyW", "Ctrl+Alt+KeyW", "Ctrl+Digit5", "Ctrl+F5", "Ctrl+Enter"]) expect(refusal(b, false), b).toBe("");
    // macOS: ⌃W is not the app's default modifier but is the user's to take.
    expect(refusal("Ctrl+KeyW", true)).toBe("");
    // Every Linux default passes.
    for (const a of ACTIONS) for (const b of a.linux) expect(refusal(b, false), b).toBe("");
    // A locked key says its own reason.
    expect(refusal("Meta+KeyQ", true)).toBe("Quits the app on every platform");
    expect(refusal("Meta+KeyM", true)).toBe("Owned by the macOS menu (Window → Minimize)");
    expect(refusal("Meta+Ctrl+KeyF", true)).toBe("Owned by the macOS menu (View → Toggle Full Screen)");
    expect(refusal("Ctrl+KeyQ", false)).toBe("Quits the app on every platform");
    expect(refusal("Meta+KeyM", false)).toBe("");
    expect(lockedKeys(true).map((l) => l.binding)).toEqual(["Meta+KeyQ", "Meta+KeyM", "Meta+Ctrl+KeyF", "Slash", "Meta+Period"]);
    expect(lockedKeys(false).map((l) => l.binding)).toEqual(["Ctrl+KeyQ", "Slash", "Ctrl+Shift+Period"]);
    // The Sandboxes drawer's ••• key can't be given to another action.
    expect(refusal("Meta+Period", true)).toBe("Opens the Sandboxes drawer's ••• menu");
    expect(refusal("Ctrl+Shift+Period", false)).toBe("Opens the Sandboxes drawer's ••• menu");
    expect(lockedKeys(true)[1]?.reason).toMatch(/^Owned by the macOS menu/);
  });

  it("refuses_every_key_of_the_macos_app_menu", () => {
    const locked = new Set(lockedKeys(true).map((l) => l.binding));
    for (const m of MAC_MENU_KEYS) {
      const why = refusal(m.binding, true);
      expect(why, m.item).toBe(locked.has(m.binding) ? lockedKeys(true).find((l) => l.binding === m.binding)?.reason : `Used by the macOS menu (${m.item})`);
      expect(why, m.item).not.toBe("");
      // Not on Linux: there is no app menu (Meta+H etc. are bindable there).
      if (!locked.has(m.binding)) expect(refusal(m.binding, false), m.item).toBe("");
      // An override onto it is ignored on macOS.
      expect(bindings("kill", true, { kill: m.binding }), m.item).toEqual(["Meta+Shift+KeyK"]);
    }
    expect(MAC_MENU_KEYS.map((m) => m.item)).toEqual(["Hide", "Hide Others", "Quit", "Undo", "Redo", "Cut", "Copy", "Paste", "Select All", "Minimize", "Toggle Full Screen"]);
    // No default binding is a menu key.
    for (const a of ACTIONS) for (const b of bindings(a.id, true)) expect(MAC_MENU_KEYS.some((m) => m.binding === b), b).toBe(false);
  });

  it("menu_keys_match_lib_rs_and_the_docs", () => {
    const norm = (t: string) => t.replace(/\s+/g, " ");
    const src = norm(libRs);
    for (const m of MAC_MENU_KEYS) expect(src, m.item).toContain(norm(m.source));
    // Every predefined item lib.rs installs with a key is listed.
    for (const fn of ["hide", "hide_others", "quit", "undo", "redo", "cut", "copy", "paste", "select_all"]) {
      expect(MAC_MENU_KEYS.some((m) => m.source === `Item::${fn}(`), fn).toBe(true);
    }
    for (const m of MAC_MENU_KEYS) expect(desktopDoc, m.item).toContain(m.item);
  });

  it("finds_conflicts_with_other_actions_only", () => {
    expect(conflictOf(["new-sandbox"], ["Meta+KeyK"], true)).toBe("palette");
    expect(conflictOf(["palette"], ["Meta+KeyK"], true)).toBeNull();
    expect(conflictOf(["open-folder"], ["Ctrl+Tab"], true)).toBe("next-tab");
    expect(conflictOf(["zoom"], ["Meta+Digit3"], true)).toBe("focus-3");
    expect(conflictOf(["zoom"], ["Meta+KeyK"], true, { palette: null })).toBeNull();
    // Every default binding is unique per platform.
    for (const mac of [true, false]) {
      const all = ACTIONS.flatMap((a) => bindings(a.id, mac));
      expect(new Set(all).size).toBe(all.length);
    }
  });
});
