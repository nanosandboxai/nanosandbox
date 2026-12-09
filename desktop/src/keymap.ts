// The app's keyboard shortcuts and their platform modifier. macOS: ⌘ (Ctrl
// stays with the terminal). Linux: Ctrl+Shift, so every plain Ctrl key
// (Ctrl+W, Ctrl+K, Ctrl+N, …) reaches the terminal pane. Pure: no DOM beyond
// `navigator`.

/** Whether the app runs on macOS (the ⌘ modifier). */
export function isMac(): boolean {
  const nav = typeof navigator === "undefined" ? null : navigator;
  if (!nav) return false;
  const data = (nav as Navigator & { userAgentData?: { platform?: string } }).userAgentData;
  return /mac/i.test(data?.platform ?? nav.platform ?? "") || /Mac OS X|Macintosh/.test(nav.userAgent);
}

type Keys = Pick<KeyboardEvent, "metaKey" | "ctrlKey" | "shiftKey" | "altKey" | "key"> & { code?: string };

/**
 * Whether the platform's shortcut modifier is held (Shift aside on macOS):
 * ⌘ without Ctrl on macOS; Ctrl+Shift without Meta elsewhere.
 */
export function modHeld(e: Pick<KeyboardEvent, "metaKey" | "ctrlKey" | "shiftKey">, mac: boolean = isMac()): boolean {
  return mac ? e.metaKey && !e.ctrlKey : e.ctrlKey && e.shiftKey && !e.metaKey;
}

/** A shortcut the app handles (Workspace keys plus the global ones). */
export type AppKey =
  | { kind: "focus"; index: number }
  | { kind: "tab"; step: 1 | -1 }
  | { kind: "zoom" }
  | { kind: "hide" }
  | { kind: "kill" }
  | { kind: "palette" }
  | { kind: "newAgent" }
  | { kind: "openFolder" }
  | { kind: "minimize" }
  | { kind: "fullscreen" };

/** The digit 1–9 of a key press (by `code`, since Shift turns `1` into `!`). */
function digit(e: Keys): number | null {
  const m = /^Digit([1-9])$/.exec(e.code ?? "") ?? /^([1-9])$/.exec(e.key);
  return m ? Number(m[1]) : null;
}

/**
 * The app shortcut `e` is, or null (then the key belongs to the page or the
 * terminal). Both: Ctrl+Tab / Ctrl+Shift+Tab (next / previous tab). macOS:
 * ⌘1–9, ⌘⇧] / ⌘⇧[, ⌘⏎, ⌘W, ⌘⇧K, ⌘K, ⌘N, ⌘O, ⌘M, ⌃⌘F. Linux:
 * Ctrl+Shift+1–9, +PageDown / +PageUp, +Enter, +W, +K (kill), +P (palette),
 * +N, +O (open folder), +M (minimise), +F (full screen). Plain Tab is never
 * the app's.
 */
export function appKey(e: Keys, mac: boolean = isMac()): AppKey | null {
  if (e.key === "Tab" && e.ctrlKey && !e.metaKey && !e.altKey) return { kind: "tab", step: e.shiftKey ? -1 : 1 };
  // ⌃⌘F, the macOS full-screen key (the only app key with Ctrl on macOS).
  if (mac && e.metaKey && e.ctrlKey && !e.shiftKey && !e.altKey && (e.code === "KeyF" || e.key.toLowerCase() === "f")) {
    return { kind: "fullscreen" };
  }
  if (!modHeld(e, mac) || e.altKey) return null;
  const key = e.key.toLowerCase();
  const n = digit(e);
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
    if (!e.shiftKey && key === "m") return { kind: "minimize" };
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

/** `⌘K` on macOS, `Ctrl+Shift+K` elsewhere; `shift` adds ⇧ on macOS only. */
export function shortcut(key: string, opts: { shift?: boolean; mac?: boolean } = {}): string {
  const mac = opts.mac ?? isMac();
  return mac ? `⌘${opts.shift ? "⇧" : ""}${key}` : `Ctrl+Shift+${key}`;
}

/** The command palette's shortcut: ⌘K / Ctrl+Shift+P. */
export function paletteShortcut(mac: boolean = isMac()): string {
  return mac ? "⌘K" : "Ctrl+Shift+P";
}

/**
 * Whether a key press comes from somewhere that types text: a terminal
 * pane (xterm), an input, a textarea, a select or an editable element. Then
 * a plain `/` is that text, not the palette.
 */
export function typingTarget(path: readonly EventTarget[]): boolean {
  return path.some((t) => {
    if (!(t instanceof HTMLElement)) return false;
    const tag = t.tagName;
    return (
      tag === "INPUT" ||
      tag === "TEXTAREA" ||
      tag === "SELECT" ||
      tag === "NSB-TERMINAL" ||
      t.isContentEditable ||
      t.getAttribute("contenteditable") === "true" ||
      t.classList.contains("xterm")
    );
  });
}

/** Whether `e` is a plain `/` typed outside a terminal or text field: it opens the palette pre-filled with `/`. */
export function slashOpensPalette(e: KeyboardEvent): boolean {
  return e.key === "/" && !e.metaKey && !e.ctrlKey && !e.altKey && !typingTarget(e.composedPath());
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
    { keys: `${k("1")}–${k("9")}`, action: "Select tab 1–9 / focus pane 1–9 (Workspace)" },
    { keys: mac ? "⌘⇧] · Ctrl+Tab" : "Ctrl+Tab · Ctrl+Shift+PageDown", action: "Next tab (focus the next pane)" },
    { keys: mac ? "⌘⇧[ · Ctrl+Shift+Tab" : "Ctrl+Shift+Tab · Ctrl+Shift+PageUp", action: "Previous tab (focus the previous pane)" },
    { keys: k(mac ? "⏎" : "Enter"), action: "Zoom / unzoom the focused pane" },
    { keys: k("W"), action: "Hide the focused pane (it keeps running)" },
    { keys: k("K", true), action: "Kill the focused pane's sandbox (asks first)" },
    { keys: paletteShortcut(mac), action: "Command palette" },
    { keys: k("N"), action: "New sandbox" },
    { keys: k("O"), action: "Open a project folder" },
    { keys: k("M"), action: "Minimise the window" },
    { keys: mac ? "⌃⌘F" : k("F"), action: "Full screen on / off" },
    { keys: "/", action: "Command palette (outside a terminal)" }
  ];
}
