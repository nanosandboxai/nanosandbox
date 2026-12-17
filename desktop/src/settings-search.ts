// The Settings page's sections and its "Find a setting" index (Variant A of
// desktop/design/sketches/settings-variants.html). Pure: no DOM, no IPC.
import { html, type TemplateResult } from "lit";
import type { IconName } from "./components/icons";

export type SettingsSection = "defaults" | "keys" | "storage" | "terminal" | "shortcuts" | "about";

export interface SectionInfo {
  key: SettingsSection;
  title: string;
  group: "Sandboxes" | "System" | "App";
  /** The nav item's stroke icon (the rail's look, see `components/icons.ts`). */
  icon: IconName;
}

/** The sub-navigation, in order. */
export const SECTIONS: readonly SectionInfo[] = [
  { key: "defaults", title: "Sandboxes", group: "Sandboxes", icon: "box" },
  { key: "keys", title: "Provider keys", group: "Sandboxes", icon: "key" },
  { key: "storage", title: "Runtime & storage", group: "System", icon: "disk" },
  { key: "terminal", title: "Terminal & appearance", group: "System", icon: "terminal" },
  { key: "shortcuts", title: "Keyboard shortcuts", group: "System", icon: "keyboard" },
  { key: "about", title: "About", group: "App", icon: "info" }
];

export function isSection(value: string): value is SettingsSection {
  return SECTIONS.some((s) => s.key === value);
}

/** One findable setting: its row label as shown, and other words it answers to. */
export interface SettingEntry {
  section: SettingsSection;
  label: string;
  keywords: readonly string[];
}

const entry = (section: SettingsSection, label: string, ...keywords: string[]): SettingEntry => ({ section, label, keywords });

/** Every row the filter can find, in page order. */
export const SETTINGS_INDEX: readonly SettingEntry[] = [
  entry("defaults", "New sandbox", "sheet", "prefill", "sandbox defaults", "defaults"),
  entry("defaults", "Default agent", "new sandbox", "claude", "codex", "goose"),
  entry("defaults", "Project", "last used", "ask", "folder"),
  entry("defaults", "Default model", "model", "provider catalog"),
  entry("defaults", "Resources & policy", "resources", "policy"),
  entry("defaults", "vCPUs", "cpu", "cores", "resources"),
  entry("defaults", "Memory", "ram", "gb", "resources"),
  entry("defaults", "Timeout", "lifetime", "seconds"),
  entry("defaults", "Permissions", "accept-edits", "allow-all", "policy"),
  entry("keys", "Keys", "api key", "anthropic", "openai", "gemini", "openrouter", "token", "credentials", "provider"),
  entry("keys", "Secret store", "vault", "encrypted", "encryption", "secrets"),
  entry("keys", "Encrypted store", "vault", "reset", "key file", "secrets.vault"),
  entry("keys", "Import from Keychain", "keychain", "secret service", "migrate", "import"),
  entry("keys", "From your login shell", "shell", "dock", "environment", "env"),
  entry("keys", "Import from login shell", "shell", "environment", "env", "zsh", "bash", "dock"),
  entry("storage", "Runtime", "helper", "nanosb-runtime"),
  entry("storage", "State", "runtime", "running", "starting", "restarting", "needs attention", "status"),
  entry("storage", "Version", "runtime", "protocol", "outdated", "update"),
  entry("storage", "Source", "helper", "bundled", "installed"),
  entry("storage", "Runtime folder", "runtime", "version", "desktop/runtime", "NANOSB_RUNTIME_DIR"),
  entry("storage", "Last restart", "restarted", "runtime"),
  entry("storage", "Helper socket", "helper.sock", "socket"),
  entry("storage", "Capabilities", "features"),
  entry("storage", "Controls", "restart runtime", "repair installation", "helper log", "log", "reinstall"),
  entry("storage", "Data location", "paths", "files"),
  entry("storage", "NANOSB_HOME", "home", "data", "reveal", "folder"),
  entry("storage", "Desktop data", "workspace.json", "recent.json", "settings.json"),
  entry("storage", "Sandbox logs", "logs"),
  entry("storage", "Disk usage", "disk", "size", "space", "images", "sandboxes", "clones"),
  entry("storage", "Image cache", "images", "cache"),
  entry("storage", "Cleanup", "gc", "clean up", "preview cleanup", "free space", "remove"),
  entry("terminal", "Appearance", "look"),
  entry("terminal", "Theme", "dark", "light", "system", "appearance", "colour", "color"),
  entry("terminal", "Default workspace layout", "tabs", "grid", "layout", "workspace"),
  entry("terminal", "Terminal", "xterm"),
  entry("terminal", "Font size", "font", "text size", "px", "zoom"),
  entry("terminal", "Scrollback", "lines", "history", "buffer"),
  entry("terminal", "Cursor", "block", "bar", "underline", "caret"),
  entry("terminal", "Cursor blink", "blink", "caret"),
  entry("shortcuts", "Keyboard shortcuts", "keymap", "shortcut", "keys", "hotkey", "keybinding", "rebind", "reset all"),
  entry("shortcuts", "Select tab 1–9", "focus", "pane", "digit", "switch tab"),
  entry("shortcuts", "Next tab", "focus", "pane", "ctrl+tab"),
  entry("shortcuts", "Previous tab", "focus", "pane", "ctrl+shift+tab"),
  entry("shortcuts", "Zoom the focused pane", "unzoom", "maximise", "maximize"),
  entry("shortcuts", "Hide the focused pane", "close"),
  entry("shortcuts", "Kill the focused pane's sandbox", "stop"),
  entry("shortcuts", "Command palette", "palette", "commands"),
  entry("shortcuts", "New sandbox", "create", "add"),
  entry("shortcuts", "Open a project folder", "folder", "project"),
  entry("shortcuts", "Minimise the window", "minimize", "window"),
  entry("shortcuts", "Full screen on / off", "fullscreen", "window"),
  entry("shortcuts", "Quit", "exit", "close app"),
  entry("shortcuts", "Command palette (outside a terminal)", "slash", "/"),
  entry("about", "Updates", "update", "upgrade", "new version", "restart to update"),
  entry("about", "Check for updates automatically", "update", "auto", "automatic"),
  entry("about", "Install when I quit", "update", "quit", "install"),
  entry("about", "Last checked", "update", "check now"),
  entry("about", "App version", "version", "release"),
  entry("about", "Runtime version", "runtime"),
  entry("about", "Licence", "license", "apache"),
  entry("about", "Repository", "source", "github", "code"),
  entry("about", "Docs", "documentation", "help", "website")
];

function norm(text: string): string {
  return text.trim().toLowerCase();
}

/** Whether `e` (its label, keywords or section title) answers `query`. */
export function entryMatches(e: SettingEntry, query: string): boolean {
  const q = norm(query);
  if (q === "") return false;
  const title = SECTIONS.find((s) => s.key === e.section)?.title ?? "";
  return [e.label, title, ...e.keywords].some((w) => norm(w).includes(q));
}

/** The entries `query` finds (none for a blank query). */
export function findSettings(query: string): SettingEntry[] {
  return SETTINGS_INDEX.filter((e) => entryMatches(e, query));
}

/** The sections the sub-navigation lists for `query` (all when blank). */
export function visibleSections(query: string): SectionInfo[] {
  if (norm(query) === "") return [...SECTIONS];
  const hits = new Set(findSettings(query).map((e) => e.section));
  return SECTIONS.filter((s) => hits.has(s.key));
}

/** Whether the row `label` of `section` is a hit for `query`. */
export function isHit(section: SettingsSection, label: string, query: string): boolean {
  const e = SETTINGS_INDEX.find((x) => x.section === section && x.label === label);
  return e !== undefined && entryMatches(e, query);
}

/** `text` with the first case-insensitive occurrence of `query` in a `<mark>`. */
export function highlight(text: string, query: string): TemplateResult | string {
  const q = norm(query);
  if (q === "") return text;
  const at = text.toLowerCase().indexOf(q);
  if (at < 0) return text;
  return html`${text.slice(0, at)}<mark>${text.slice(at, at + q.length)}</mark>${text.slice(at + q.length)}`;
}
