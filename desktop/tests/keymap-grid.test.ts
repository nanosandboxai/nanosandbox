// The shared keymap (src/keymap.ts via workspaceKey) and the grid placement
// (src/grid.ts): pure, no DOM.
import { beforeEach, describe, expect, it } from "vitest";
import { setPlatform } from "./fixtures";

const { workspaceKey } = await import("../src/workspace");
const { appKey, keymap, modHeld, paletteShortcut, shortcut } = await import("../src/keymap");
const { gridLayout } = await import("../src/grid");

describe("keymap and grid", () => {
  // ⌘ shortcuts by default; the Linux cases pass `mac = false`.
  beforeEach(() => setPlatform("mac"));

  it("maps_the_keymap", () => {
    const k = (init: Partial<KeyboardEvent>) =>
      workspaceKey({ metaKey: true, shiftKey: false, altKey: false, ctrlKey: false, key: "", ...init });
    expect(k({ key: "2" })).toEqual({ kind: "focus", index: 1 });
    expect(k({ key: "Enter" })).toEqual({ kind: "zoom" });
    expect(k({ key: "w" })).toEqual({ kind: "hide" });
    expect(k({ key: "K", shiftKey: true })).toEqual({ kind: "kill" });
    expect(k({ key: "k" })).toEqual({ kind: "palette" });
    expect(k({ key: "k", metaKey: false })).toBeNull();
    // Linux: Ctrl+Shift is the modifier (Shift+digit arrives as `!` with code Digit1);
    // macOS: ⌘ only (Ctrl is the terminal's).
    const linux = (init: Partial<KeyboardEvent>) =>
      workspaceKey({ metaKey: false, shiftKey: true, altKey: false, ctrlKey: true, key: "", ...init }, false);
    const mac = (init: Partial<KeyboardEvent>) =>
      workspaceKey({ metaKey: false, shiftKey: false, altKey: false, ctrlKey: true, key: "", ...init }, true);
    expect(linux({ key: "#", code: "Digit3" })).toEqual({ kind: "focus", index: 2 });
    expect(linux({ key: "Enter" })).toEqual({ kind: "zoom" });
    expect(linux({ key: "W" })).toEqual({ kind: "hide" });
    expect(linux({ key: "K" })).toEqual({ kind: "kill" });
    expect(linux({ key: "P" })).toEqual({ kind: "palette" });
    expect(linux({ key: "W", ctrlKey: false, metaKey: true })).toBeNull();
    expect(mac({ key: "w" })).toBeNull();
    expect(mac({ key: "w", ctrlKey: false, metaKey: true })).toEqual({ kind: "hide" });
    expect(modHeld({ metaKey: true, ctrlKey: true, shiftKey: false }, true)).toBe(false);
    expect([shortcut("K", { mac: true }), shortcut("K", { shift: true, mac: false }), shortcut("W", { mac: false })]).toEqual([
      "⌘K",
      "Ctrl+Shift+K",
      "Ctrl+Shift+W"
    ]);
    expect([paletteShortcut(true), paletteShortcut(false)]).toEqual(["⌘K", "Ctrl+Shift+P"]);
    expect(keymap(true).map((b) => b.keys)).toEqual([
      "⌘1–⌘9",
      "⌘⇧] · Ctrl+Tab",
      "⌘⇧[ · Ctrl+Shift+Tab",
      "⌘⏎",
      "⌘W",
      "⌘⇧K",
      "⌘K",
      "⌘N",
      "⌘O",
      "⌘M",
      "⌃⌘F",
      "/"
    ]);
    expect(keymap(false).map((b) => b.keys)).toEqual([
      "Ctrl+Shift+1–Ctrl+Shift+9",
      "Ctrl+Tab · Ctrl+Shift+PageDown",
      "Ctrl+Shift+Tab · Ctrl+Shift+PageUp",
      "Ctrl+Shift+Enter",
      "Ctrl+Shift+W",
      "Ctrl+Shift+K",
      "Ctrl+Shift+P",
      "Ctrl+Shift+N",
      "Ctrl+Shift+O",
      "Ctrl+Shift+M",
      "Ctrl+Shift+F",
      "/"
    ]);
  });

  it("maps_the_window_and_open_folder_keys", () => {
    const key = (init: Partial<KeyboardEvent>, mac: boolean) =>
      appKey({ metaKey: false, shiftKey: false, altKey: false, ctrlKey: false, key: "", ...init }, mac);
    expect(key({ key: "o", metaKey: true }, true)).toEqual({ kind: "openFolder" });
    // macOS: ⌘M and ⌃⌘F have one owner, the app menu (window_menu.rs): the page never acts on them.
    expect(key({ key: "m", metaKey: true }, true)).toBeNull();
    expect(key({ key: "f", code: "KeyF", metaKey: true, ctrlKey: true }, true)).toBeNull();
    // ⌘F alone and plain Ctrl+M / Ctrl+F stay with the page and the terminal.
    expect(key({ key: "f", metaKey: true }, true)).toBeNull();
    expect(key({ key: "m", ctrlKey: true }, true)).toBeNull();
    expect(key({ key: "m", ctrlKey: true }, false)).toBeNull();
    expect(key({ key: "f", ctrlKey: true }, false)).toBeNull();
    expect(key({ key: "M", ctrlKey: true, shiftKey: true }, false)).toEqual({ kind: "minimize" });
    expect(key({ key: "F", ctrlKey: true, shiftKey: true }, false)).toEqual({ kind: "fullscreen" });
    expect(key({ key: "O", ctrlKey: true, shiftKey: true }, false)).toEqual({ kind: "openFolder" });
    // The Workspace never acts on them: the shell does.
    expect(workspaceKey({ metaKey: false, shiftKey: true, altKey: false, ctrlKey: true, key: "M" }, false)).toBeNull();
    expect(workspaceKey({ metaKey: false, shiftKey: true, altKey: false, ctrlKey: true, key: "F" }, false)).toBeNull();
  });

  it("stretches_a_short_last_row_like_the_tui", () => {
    // 3 panes: two on top, one full-width below.
    expect(gridLayout(3, 2, 2)).toEqual({
      tracks: 2,
      rows: 2,
      cells: [
        { row: 1, col: 1, span: 1 },
        { row: 1, col: 2, span: 1 },
        { row: 2, col: 1, span: 2 }
      ]
    });
    // 5 panes: three on top, two below (6 tracks: 2 each on top, 3 each below).
    expect(gridLayout(5, 2, 3).cells.map((c) => [c.row, c.col, c.span])).toEqual([
      [1, 1, 2],
      [1, 3, 2],
      [1, 5, 2],
      [2, 1, 3],
      [2, 4, 3]
    ]);
  });

});
