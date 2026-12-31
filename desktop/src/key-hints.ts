// What tooltips show (never a label, docs/desktop-ui.md) as an action's shortcut: today's
// text while the action has its default keys, else the user's binding from
// Settings → Keyboard shortcuts (settings.json `shortcuts`).
import type { ReactiveController, ReactiveControllerHost } from "lit";
import { shortcutText } from "@nanosandbox/ui/shortcut-field";
import { bindings, defaultBindings, isMac, type ActionId } from "./keymap";
import { onSettings, settings } from "./settings";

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

/**
 * Re-renders `host` when the shortcuts change (Settings → Keyboard
 * shortcuts), so the hints it reads with {@link keyHint} at render time stay
 * current: `new KeyHints(this)` in the component. Subscribes while connected.
 */
export class KeyHints implements ReactiveController {
  private off: (() => void) | null = null;
  private seen = "";

  constructor(private readonly host: ReactiveControllerHost) {
    host.addController(this);
  }

  hostConnected(): void {
    this.seen = JSON.stringify(settings().shortcuts);
    this.off = onSettings((s) => {
      const now = JSON.stringify(s.shortcuts);
      if (now === this.seen) return;
      this.seen = now;
      this.host.requestUpdate();
    });
  }

  hostDisconnected(): void {
    this.off?.();
    this.off = null;
  }
}
