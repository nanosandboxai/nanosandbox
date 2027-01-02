// The app's keyboard shortcuts and their platform modifier. macOS: ⌘ (Ctrl
// stays with the terminal). Linux: Ctrl+Shift, so every plain Ctrl key
// (Ctrl+W, Ctrl+K, Ctrl+N, …) reaches the terminal pane. Data-driven: each
// action has default bindings per platform; the user's overrides
// (settings.json `shortcuts`, Settings → Keyboard shortcuts) replace them.
// Pure: no DOM beyond `navigator`.

/** Whether the app runs on macOS (the ⌘ modifier). */
export function isMac(): boolean {
  const nav = typeof navigator === "undefined" ? null : navigator;
  if (!nav) return false;
  const data = (nav as Navigator & { userAgentData?: { platform?: string } }).userAgentData;
  return /mac/i.test(data?.platform ?? nav.platform ?? "") || /Mac OS X|Macintosh/.test(nav.userAgent);
}

/** Whether the app runs on Windows (its own caption buttons; F11 for full screen). */
export function isWindows(): boolean {
  const nav = typeof navigator === "undefined" ? null : navigator;
  if (!nav) return false;
  const data = (nav as Navigator & { userAgentData?: { platform?: string } }).userAgentData;
  return /^win/i.test(data?.platform ?? nav.platform ?? "") || /Windows/.test(nav.userAgent);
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

/**
 * Custom bindings from settings.json `shortcuts`: action id → binding
 * (`"Meta+Shift+KeyK"`) or null (unbound). An action that is not listed keeps
 * its defaults; unknown ids are ignored.
 */
export type Overrides = Readonly<Record<string, string | null | undefined>>;

/** The stable ids of the actions a user can rebind. */
export type ActionId =
  | `focus-${1 | 2 | 3 | 4 | 5 | 6 | 7 | 8 | 9}`
  | "next-tab"
  | "prev-tab"
  | "zoom"
  | "hide"
  | "kill"
  | "palette"
  | "new-sandbox"
  | "open-folder"
  | "minimize"
  | "fullscreen";

/** One app action and its default bindings per platform (today's keys). */
export interface Action {
  id: ActionId;
  key: AppKey;
  mac: readonly string[];
  linux: readonly string[];
  /** Windows' own defaults; absent: the Linux ones. */
  windows?: readonly string[];
}

const DIGITS = [1, 2, 3, 4, 5, 6, 7, 8, 9] as const;

/**
 * Every rebindable action, in match order. A binding is canonical:
 * modifiers `Meta`, `Ctrl`, `Alt`, `Shift` (in that order) then the key's
 * `KeyboardEvent.code` name, joined by `+` (settings_store.rs
 * `valid_binding`). A letter (`KeyW`) means the key that types it in the
 * current layout; other keys are physical (see `codeOf`).
 */
export const ACTIONS: readonly Action[] = [
  // Ctrl+Tab / Ctrl+Shift+Tab are next / previous on both platforms.
  { id: "next-tab", key: { kind: "tab", step: 1 }, mac: ["Meta+Shift+BracketRight", "Ctrl+Tab"], linux: ["Ctrl+Tab", "Ctrl+Shift+PageDown"] },
  { id: "prev-tab", key: { kind: "tab", step: -1 }, mac: ["Meta+Shift+BracketLeft", "Ctrl+Shift+Tab"], linux: ["Ctrl+Shift+Tab", "Ctrl+Shift+PageUp"] },
  ...DIGITS.map((n): Action => ({ id: `focus-${n}`, key: { kind: "focus", index: n - 1 }, mac: [`Meta+Digit${n}`], linux: [`Ctrl+Shift+Digit${n}`] })),
  { id: "zoom", key: { kind: "zoom" }, mac: ["Meta+Enter"], linux: ["Ctrl+Shift+Enter"] },
  { id: "hide", key: { kind: "hide" }, mac: ["Meta+KeyW"], linux: ["Ctrl+Shift+KeyW"] },
  { id: "kill", key: { kind: "kill" }, mac: ["Meta+Shift+KeyK"], linux: ["Ctrl+Shift+KeyK"] },
  { id: "palette", key: { kind: "palette" }, mac: ["Meta+KeyK"], linux: ["Ctrl+Shift+KeyP"] },
  { id: "new-sandbox", key: { kind: "newAgent" }, mac: ["Meta+KeyN"], linux: ["Ctrl+Shift+KeyN"] },
  { id: "open-folder", key: { kind: "openFolder" }, mac: ["Meta+KeyO"], linux: ["Ctrl+Shift+KeyO"] },
  // Windows: minimise is the system's Win+Down (no app default); full screen is F11.
  // macOS: ⌘M and ⌃⌘F belong to the app menu (window_menu.rs), never to the page.
  { id: "minimize", key: { kind: "minimize" }, mac: [], linux: ["Ctrl+Shift+KeyM"], windows: [] },
  { id: "fullscreen", key: { kind: "fullscreen" }, mac: [], linux: ["Ctrl+Shift+KeyF"], windows: ["F11"] }
];

/** Actions the macOS app menu owns (fixed there: Window → Minimize, View → Toggle Full Screen). */
export const MENU_OWNED: ReadonlySet<ActionId> = new Set<ActionId>(["minimize", "fullscreen"]);

/** `id`'s built-in bindings on this platform (Windows' own column, else Linux's). */
export function defaultBindings(id: ActionId, mac: boolean = isMac(), win: boolean = !mac && isWindows()): readonly string[] {
  const a = ACTIONS.find((x) => x.id === id);
  if (!a) return [];
  return mac ? a.mac : win ? (a.windows ?? a.linux) : a.linux;
}

/**
 * `id`'s effective bindings: its override (none when unbound), else its
 * defaults. An override the app refuses (a hand-edited file) is ignored, and
 * on macOS the menu's actions are never the page's.
 */
export function bindings(id: ActionId, mac: boolean = isMac(), overrides: Overrides = {}): readonly string[] {
  if (mac && MENU_OWNED.has(id)) return [];
  const o = overrides[id];
  if (o === null) return [];
  if (o !== undefined && refusal(o, mac) === "") return [o];
  return defaultBindings(id, mac);
}

/** Modifier keys pressed on their own (no binding yet). */
const MODIFIER_KEYS = new Set(["Meta", "Control", "Alt", "Shift", "OS"]);
/** `KeyboardEvent.code` for a `key` when the event has no code (synthetic events). */
const KEY_CODES: Record<string, string> = { "]": "BracketRight", "}": "BracketRight", "[": "BracketLeft", "{": "BracketLeft", "/": "Slash", " ": "Space" };

/**
 * The key of `e` as a binding names it: a letter by the character it types
 * (`e.key`, so ⌘W is the key that types "w" on AZERTY or Dvorak too, like
 * the macOS menu), anything else by its physical `code` (digits and
 * punctuation stay put across layouts; numpad digits count as digits). A key
 * that types no ASCII letter (another script, ⌥ on macOS) falls back to `code`.
 */
function codeOf(e: Keys): string {
  if (/^[a-z]$/i.test(e.key)) return `Key${e.key.toUpperCase()}`;
  const pad = /^Numpad([0-9])$/.exec(e.code ?? "");
  if (pad) return `Digit${pad[1]}`;
  if (e.code) return e.code;
  if (/^[0-9]$/.test(e.key)) return `Digit${e.key}`;
  return KEY_CODES[e.key] ?? e.key;
}

/** The canonical binding of a key press (`"Meta+Shift+KeyK"`), or null for a modifier alone. */
export function comboOf(e: Keys): string | null {
  if (MODIFIER_KEYS.has(e.key)) return null;
  const mods = [e.metaKey && "Meta", e.ctrlKey && "Ctrl", e.altKey && "Alt", e.shiftKey && "Shift"].filter((m): m is string => m !== false);
  return [...mods, codeOf(e)].join("+");
}

/**
 * The app shortcut `e` is, or null (then the key belongs to the page or the
 * terminal): the first action whose effective binding (defaults ⊕
 * `overrides`) is exactly `e`'s combination. Defaults — both: Ctrl+Tab /
 * Ctrl+Shift+Tab (next / previous tab). macOS: ⌘1–9, ⌘⇧] / ⌘⇧[, ⌘⏎, ⌘W,
 * ⌘⇧K, ⌘K, ⌘N, ⌘O (⌘M and ⌃⌘F belong to the app menu's Minimize / Toggle
 * Full Screen, `window_menu.rs`, never to the page). Windows: as Linux, but F11
 * is full screen and minimise has no default (the system's Win+Down). Linux: Ctrl+Shift+1–9,
 * +PageDown / +PageUp, +Enter, +W, +K (kill), +P (palette), +N, +O (open
 * folder), +M (minimise), +F (full screen). Plain Tab is never the app's.
 */
export function appKey(e: Keys, mac: boolean = isMac(), overrides: Overrides = {}): AppKey | null {
  const combo = comboOf(e);
  if (combo === null) return null;
  const hit = ACTIONS.find((a) => bindings(a.id, mac, overrides).includes(combo));
  return hit ? { ...hit.key } : null;
}

/** One line of Settings → Keyboard shortcuts: a label and the action(s) it binds. */
export interface ShortcutRow {
  label: string;
  ids: readonly ActionId[];
  /** Help under the label. */
  help?: string;
  /** Select tab 1–9: one binding's modifiers for the nine digits. */
  digits?: boolean;
}

/** Settings → Keyboard shortcuts, in order. */
export const SHORTCUT_ROWS: readonly ShortcutRow[] = [
  { label: "Select tab 1–9", ids: DIGITS.map((n): ActionId => `focus-${n}`), help: "Focuses pane 1–9 in the Workspace", digits: true },
  { label: "Next tab", ids: ["next-tab"] },
  { label: "Previous tab", ids: ["prev-tab"] },
  { label: "Zoom the focused pane", ids: ["zoom"], help: "Again to unzoom" },
  { label: "Hide the focused pane", ids: ["hide"], help: "It keeps running" },
  { label: "Kill the focused pane's sandbox", ids: ["kill"], help: "Asks first" },
  { label: "Command palette", ids: ["palette"] },
  { label: "Launch agent", ids: ["new-sandbox"] },
  { label: "Open a project folder", ids: ["open-folder"] },
  { label: "Minimise the window", ids: ["minimize"] },
  { label: "Full screen on / off", ids: ["fullscreen"] }
];

/** The Settings row that binds `id`. */
export function rowOf(id: ActionId): ShortcutRow | undefined {
  return SHORTCUT_ROWS.find((r) => r.ids.includes(id));
}

// ── What a user binding may be ────────────────────────────────────────────

/** A key the user can't rebind, and why. */
export interface LockedKey {
  binding: string;
  action: string;
  reason: string;
}

/** A key the macOS app menu owns: the item, and the code in `lib.rs` that installs it (whitespace-normalised). */
export interface MenuKey {
  binding: string;
  item: string;
  source: string;
}

/**
 * Every key the macOS app menu installs (`desktop/src-tauri/src/lib.rs`): the
 * one list the recorder refuses, the Settings lock rows and docs/desktop.md
 * (checked by tests/keymap-overrides.test.ts) follow.
 */
export const MAC_MENU_KEYS: readonly MenuKey[] = [
  { binding: "Meta+KeyH", item: "Hide", source: "Item::hide(" },
  { binding: "Meta+Alt+KeyH", item: "Hide Others", source: "Item::hide_others(" },
  // Our own item (it asks about unsaved edits first: src-tauri/src/quit.rs).
  { binding: "Meta+KeyQ", item: "Quit", source: 'item(quit::MENU_QUIT, &quit, Some("Cmd+Q"))' },
  { binding: "Meta+KeyZ", item: "Undo", source: "Item::undo(" },
  { binding: "Meta+Shift+KeyZ", item: "Redo", source: "Item::redo(" },
  { binding: "Meta+KeyX", item: "Cut", source: "Item::cut(" },
  { binding: "Meta+KeyC", item: "Copy", source: "Item::copy(" },
  { binding: "Meta+KeyV", item: "Paste", source: "Item::paste(" },
  { binding: "Meta+KeyA", item: "Select All", source: "Item::select_all(" },
  { binding: "Meta+KeyM", item: "Minimize", source: '"Minimize", Some("Cmd+M")' },
  { binding: "Meta+Ctrl+KeyF", item: "Toggle Full Screen", source: '"Toggle Full Screen", Some("Ctrl+Cmd+F")' }
];

/** Quit, the macOS menu's window keys, `/` and the Sandboxes drawer's ••• key: fixed, shown with a lock. */
export function lockedKeys(mac: boolean = isMac()): LockedKey[] {
  const menu = "Owned by the macOS menu";
  return [
    { binding: mac ? "Meta+KeyQ" : "Ctrl+KeyQ", action: "Quit", reason: "Quits the app on every platform" },
    ...(mac
      ? [
          { binding: "Meta+KeyM", action: "Minimise the window", reason: `${menu} (Window → Minimize)` },
          { binding: "Meta+Ctrl+KeyF", action: "Full screen on / off", reason: `${menu} (View → Toggle Full Screen)` }
        ]
      : []),
    { binding: "Slash", action: "Command palette (outside a terminal)", reason: "Typing / outside a terminal or text field opens the palette" },
    {
      binding: mac ? "Meta+Period" : "Ctrl+Shift+Period",
      action: "More actions (Sandboxes drawer)",
      reason: "Opens the Sandboxes drawer's ••• menu"
    }
  ];
}

/** Keys the terminal needs (Ctrl+C interrupt, Ctrl+D end of input, Ctrl+Z suspend, Ctrl+L clear, Ctrl+R history search). */
const TERMINAL_KEYS = ["Ctrl+KeyC", "Ctrl+KeyD", "Ctrl+KeyZ", "Ctrl+KeyL", "Ctrl+KeyR"];

/** Why Linux refuses Ctrl+<letter> without Shift or Alt (readline: Ctrl+W, A, E, U, K, …). */
export const READLINE_REASON = "Ctrl+letter is the terminal's; add Shift or Alt";

/**
 * Why `binding` can't be a user's shortcut ("" = it can): a key without
 * Meta/Ctrl (F1–F12 aside), Ctrl+C / D / Z / L / R (the terminal's), on
 * Linux any Ctrl+<letter> without Shift or Alt (readline's Ctrl+W / A / E /
 * U / K …; the defaults use Ctrl+Shift), Tab without Ctrl, a locked key (its
 * reason) or, on macOS, a key of the app menu (`MAC_MENU_KEYS`).
 */
export function refusal(binding: string, mac: boolean = isMac()): string {
  const parts = binding.split("+");
  const key = parts[parts.length - 1] ?? "";
  const locked = lockedKeys(mac).find((l) => l.binding === binding);
  if (locked) return locked.reason;
  const menu = mac ? MAC_MENU_KEYS.find((m) => m.binding === binding) : undefined;
  if (menu) return `Used by the macOS menu (${menu.item})`;
  if (TERMINAL_KEYS.includes(binding)) return "The terminal needs that key";
  if (!mac && parts.includes("Ctrl") && !parts.includes("Shift") && !parts.includes("Alt") && /^Key[A-Z]$/.test(key)) return READLINE_REASON;
  if (key === "Tab" && !parts.includes("Ctrl")) return "Tab needs Ctrl";
  if (!parts.includes("Meta") && !parts.includes("Ctrl") && !/^F([1-9]|1[0-2])$/.test(key)) return mac ? "Add ⌘ or ⌃ (or use F1–F12)" : "Add Ctrl or Meta (or use F1–F12)";
  return "";
}

/** The other action (not in `ids`) whose effective bindings include one of `combos`, or null. */
export function conflictOf(ids: readonly ActionId[], combos: readonly string[], mac: boolean = isMac(), overrides: Overrides = {}): ActionId | null {
  const other = ACTIONS.find((a) => !ids.includes(a.id) && bindings(a.id, mac, overrides).some((b) => combos.includes(b)));
  return other?.id ?? null;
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

/** One default shortcut as the platform writes it (the docs' Keymap table). */
export interface KeyBinding {
  keys: string;
  action: string;
}

/** Every default shortcut, as the platform writes it (Settings → Keyboard shortcuts shows the effective ones). */
export function keymap(mac: boolean = isMac(), win: boolean = !mac && isWindows()): KeyBinding[] {
  const k = (key: string, shift = false) => shortcut(key, { shift, mac });
  return [
    { keys: `${k("1")}–${k("9")}`, action: "Select tab 1–9 / focus pane 1–9 (Workspace)" },
    { keys: mac ? "⌘⇧] · Ctrl+Tab" : "Ctrl+Tab · Ctrl+Shift+PageDown", action: "Next tab (focus the next pane)" },
    { keys: mac ? "⌘⇧[ · Ctrl+Shift+Tab" : "Ctrl+Shift+Tab · Ctrl+Shift+PageUp", action: "Previous tab (focus the previous pane)" },
    { keys: k(mac ? "⏎" : "Enter"), action: "Zoom / unzoom the focused pane" },
    { keys: k("W"), action: "Hide the focused pane (it keeps running)" },
    { keys: k("K", true), action: "Kill the focused pane's sandbox (asks first)" },
    { keys: paletteShortcut(mac), action: "Command palette" },
    { keys: k("N"), action: "Launch agent" },
    { keys: k("O"), action: "Open a project folder" },
    // macOS: the app menu's items (Window → Minimize, View → Toggle Full Screen).
    // Windows: minimise is the system's Win+Down, full screen is F11.
    { keys: win ? "Win+Down (system)" : k("M"), action: "Minimise the window" },
    { keys: mac ? "⌃⌘F" : win ? "F11" : k("F"), action: "Full screen on / off" },
    { keys: "/", action: "Command palette (outside a terminal)" }
  ];
}
