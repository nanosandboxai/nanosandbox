// What tooltips, menus and buttons show as an action's shortcut: today's
// text while the action has its default keys, else the user's binding from
// Settings → Keyboard shortcuts (settings.json `shortcuts`).
import { shortcutText } from "@nanosandbox/ui/shortcut-field";
import { bindings, defaultBindings, isMac, type ActionId } from "./keymap";
import { settings } from "./settings";

/** `id`'s hint: `legacy` (e.g. `shortcut("N")`) with its defaults, else its first binding ("" when unbound). */
export function keyHint(id: ActionId, legacy: string, mac: boolean = isMac()): string {
  const now = bindings(id, mac, settings().shortcuts);
  const def = defaultBindings(id, mac);
  if (now.length === def.length && now.every((b, i) => b === def[i])) return legacy;
  return now[0] ? shortcutText(now[0], mac) : "";
}

/** "`label` (`hint`)", or just `label` when the action is unbound. */
export function withHint(label: string, hint: string): string {
  return hint ? `${label} (${hint})` : label;
}
