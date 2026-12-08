// The app's keyboard shortcuts and their platform modifier: ⌘ on macOS,
// Ctrl (or the Super/Meta key) on Linux. Pure: no DOM beyond `navigator`.

/** Whether the app runs on macOS (the ⌘ modifier). */
export function isMac(): boolean {
  const nav = typeof navigator === "undefined" ? null : navigator;
  if (!nav) return false;
  const data = (nav as Navigator & { userAgentData?: { platform?: string } }).userAgentData;
  return /mac/i.test(data?.platform ?? nav.platform ?? "") || /Mac OS X|Macintosh/.test(nav.userAgent);
}

type Mods = Pick<KeyboardEvent, "metaKey" | "ctrlKey">;

/**
 * Whether the platform's shortcut modifier is held: ⌘ (and not Ctrl, which
 * the terminal owns) on macOS; Ctrl or Meta elsewhere.
 */
export function modHeld(e: Mods, mac: boolean = isMac()): boolean {
  return mac ? e.metaKey && !e.ctrlKey : e.metaKey || e.ctrlKey;
}

/** `⌘` on macOS, `Ctrl+` elsewhere (prefix for a key). */
export function modLabel(mac: boolean = isMac()): string {
  return mac ? "⌘" : "Ctrl+";
}

/** `⇧` on macOS, `Shift+` elsewhere. */
export function shiftLabel(mac: boolean = isMac()): string {
  return mac ? "⇧" : "Shift+";
}

/** A shortcut as the platform writes it: `shortcut("K", { shift: true })` → `⌘⇧K` / `Ctrl+Shift+K`. */
export function shortcut(key: string, opts: { shift?: boolean; mac?: boolean } = {}): string {
  const mac = opts.mac ?? isMac();
  return `${modLabel(mac)}${opts.shift ? shiftLabel(mac) : ""}${key}`;
}

/** One row of the Settings page's keymap table. */
export interface KeyBinding {
  keys: string;
  action: string;
}

/** Every shortcut the app handles, as the platform writes it. */
export function keymap(mac: boolean = isMac()): KeyBinding[] {
  const k = (key: string, shift = false) => shortcut(key, { shift, mac });
  return [
    { keys: `${k("1")}–${k("9")}`, action: "Focus pane 1–9 (Workspace)" },
    { keys: k("⏎"), action: "Zoom / unzoom the focused pane" },
    { keys: k("W"), action: "Hide the focused pane (it keeps running)" },
    { keys: k("K", true), action: "Kill the focused pane's sandbox (asks first)" },
    { keys: k("K"), action: "Command palette" },
    { keys: k("N"), action: "New agent" },
    { keys: "/", action: "Open the palette with a /command (empty Workspace input)" }
  ];
}
