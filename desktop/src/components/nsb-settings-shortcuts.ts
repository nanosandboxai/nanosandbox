import { LitElement, css, html } from "lit";
import { notifyError } from "../errors";
import { live } from "lit/directives/live.js";
import { boxSizing } from "../styles/shared";
import type { Settings } from "../ipc/bindings/Settings";
import {
  ACTIONS,
  MENU_OWNED,
  SHORTCUT_ROWS,
  bindings,
  conflictOf,
  defaultBindings,
  isMac,
  isWindows,
  lockedKeys,
  refusal,
  rowOf,
  type ActionId,
  type ShortcutRow
} from "../keymap";
import { defaultSettings, patchSettings } from "../settings";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/dialog";
import "@nanosandbox/ui/shortcut-field";
import { shortcutText } from "@nanosandbox/ui/shortcut-field";
import type { ValueDetail } from "@nanosandbox/ui/text-field";
import { barIcon, barIconStyles, iconButtonStyles } from "./icons";
import { cardHeading, cardHit, findRow } from "./settings-row";
import { settingsStyles } from "./settings.styles";

type Shortcuts = Settings["shortcuts"];

/** A combination another action already uses, waiting for "Use here" or Cancel. */
interface Pending {
  row: ShortcutRow;
  value: string;
  other: ActionId;
  /** Reset to the defaults (the row's overrides go) instead of binding `value`. */
  reset: boolean;
}

/** The nine bindings a "Select tab 1–9" value ("Meta+Digit") stands for. */
function combos(row: ShortcutRow, value: string): string[] {
  if (!value) return [];
  return row.digits ? row.ids.map((_, i) => value.replace(/Digit$/, `Digit${i + 1}`)) : [value];
}

/** `map` with `row` bound to `value` ("" = unbound); a value equal to the one default drops the override. */
export function withBinding(map: Shortcuts, row: ShortcutRow, value: string, mac: boolean): Shortcuts {
  const next = { ...map };
  const all = combos(row, value);
  row.ids.forEach((id, i) => {
    const want = all[i] ?? null;
    const def = defaultBindings(id, mac);
    if (want !== null && def.length === 1 && def[0] === want) delete next[id];
    else next[id] = want;
  });
  return next;
}

/** `map` with `other` no longer on any of `taken` (its row unbound, or left with its other default). */
export function without(map: Shortcuts, other: ActionId, taken: readonly string[], mac: boolean): Shortcuts {
  const next = { ...map };
  const row = rowOf(other);
  const ids = row?.digits ? row.ids : [other];
  for (const id of ids) next[id] = bindings(id, mac, map).find((b) => !taken.includes(b)) ?? null;
  return next;
}

/**
 * Settings → Keyboard shortcuts: every app action as an `nsb-row` with an
 * `nsb-shortcut-field` (click, press the keys; Esc cancels, Backspace
 * clears), a Reset icon button when it differs from the default, and the
 * locked keys (Quit, the macOS menu's ⌘M / ⌃⌘F, `/`) with a lock and why.
 * A combination another action uses asks first ("Use here" unbinds the
 * other). Saved in settings.json `shortcuts`; the shell and the Workspace
 * follow at once.
 */
export class NsbSettingsShortcuts extends LitElement {
  static properties = {
    query: {},
    settings: { attribute: false },
    pending: { state: true },
    asking: { state: true },
    saving: { state: true }
  };

  query = "";
  settings: Settings = defaultSettings();
  pending: Pending | null = null;
  /** The Reset all confirm is open. */
  asking = false;
  /** A save is under way: the fields wait (no second save on a stale map). */
  saving = false;

  static styles = [
    boxSizing,
    settingsStyles,
    barIconStyles,
    iconButtonStyles,
    css`
      .end {
        flex: none;
        width: 28px;
        height: 28px;
        display: inline-grid;
        place-items: center;
        color: var(--text-muted);
      }
      .conflict {
        color: var(--err);
      }
      .ask {
        display: flex;
        flex-wrap: wrap;
        align-items: center;
        gap: 6px;
        margin-top: 4px;
      }
    `
  ];

  private get map(): Shortcuts {
    return this.settings.shortcuts ?? {};
  }

  private async save(map: Shortcuts): Promise<void> {
    if (this.saving) return;
    this.saving = true;
    try {
      await patchSettings({ shortcuts: map });
    } catch (err) {
      notifyError("Could not save the shortcuts", err, { source: "settings" });
    } finally {
      this.pending = null;
      this.saving = false;
      this.requestUpdate();
    }
  }

  /** The row's binding as its field shows it ("" = unbound). */
  private value(row: ShortcutRow, mac: boolean): string {
    const first = bindings(row.ids[0], mac, this.map)[0] ?? "";
    return row.digits ? first.replace(/Digit1$/, "Digit") : first;
  }

  /** The combinations `row` would take: `value`'s, or on a reset every default of its actions. */
  private taking(row: ShortcutRow, value: string, reset: boolean, mac: boolean): string[] {
    return reset ? row.ids.flatMap((id) => [...defaultBindings(id, mac)]) : combos(row, value);
  }

  /** `map` with `row` bound to `value`, or back on its defaults. */
  private apply(map: Shortcuts, row: ShortcutRow, value: string, reset: boolean, mac: boolean): Shortcuts {
    if (!reset) return withBinding(map, row, value, mac);
    const next = { ...map };
    for (const id of row.ids) delete next[id];
    return next;
  }

  /** Bind (or reset) `row`; a combination another action holds asks first. */
  private changed(row: ShortcutRow, value: string, mac: boolean, reset = false): void {
    if (this.saving) return;
    const other = conflictOf(row.ids, this.taking(row, value, reset, mac), mac, this.map);
    if (other !== null) {
      this.pending = { row, value, other, reset };
      return;
    }
    void this.save(this.apply(this.map, row, value, reset, mac));
  }

  private useHere(mac: boolean): void {
    const p = this.pending;
    if (!p) return;
    const map = without(this.map, p.other, this.taking(p.row, p.value, p.reset, mac), mac);
    void this.save(this.apply(map, p.row, p.value, p.reset, mac));
  }

  /** Every known action back to its default (the defaults never share a combination); ids this app does not know stay. */
  private resetAll(): void {
    const known = new Set<string>(ACTIONS.map((a) => a.id));
    void this.save(Object.fromEntries(Object.entries(this.map).filter(([id]) => !known.has(id))));
  }

  /** Back to the defaults, through the same conflict check as a new binding. */
  private resetRow(row: ShortcutRow, mac: boolean): void {
    this.changed(row, this.defaultValue(row, mac), mac, true);
  }

  private help(row: ShortcutRow, mac: boolean) {
    const p = this.pending;
    if (p && p.row === row) {
      return html`<span class="conflict" role="alert">Already used by ${rowOf(p.other)?.label ?? p.other}.</span>
        <span class="ask">
          <nsb-button size="sm" variant="outline" @click=${() => this.useHere(mac)}>Use here</nsb-button>
          <nsb-button size="sm" variant="ghost" @click=${() => (this.pending = null)}>Cancel</nsb-button>
        </span>`;
    }
    const all = bindings(row.ids[0], mac, this.map);
    const also = !row.digits && all.length > 1 ? `Also ${all.slice(1).map((b) => shortcutText(b, mac)).join(", ")}` : "";
    // Windows: the system minimises with Win+Down; the app has no default key for it.
    const system = !mac && isWindows() && row.ids[0] === "minimize" ? "Win+Down also minimises the window" : "";
    return [row.help, also, system].filter(Boolean).join(" · ") || undefined;
  }

  private renderRow(row: ShortcutRow, mac: boolean) {
    const p = this.pending;
    const value = p && p.row === row ? p.value : this.value(row, mac);
    const custom = row.ids.some((id) => this.map[id] !== undefined);
    const check = (combo: string) => refusal(row.digits ? combo.replace(/Digit$/, "Digit1") : combo, mac);
    return findRow(
      "shortcuts",
      row.label,
      this.query,
      html`<nsb-shortcut-field
          .value=${live(value)}
          ?mac=${mac}
          ?digits=${row.digits ?? false}
          ?disabled=${this.saving}
          .check=${check}
          @change=${(e: CustomEvent<ValueDetail>) => this.changed(row, e.detail.value, mac)}
        ></nsb-shortcut-field
        >${custom
          ? html`<button class="ib" aria-label="Reset ${row.label}" title="Reset to ${shortcutText(this.defaultValue(row, mac), mac) || "not set"}" ?disabled=${this.saving} @click=${() => this.resetRow(row, mac)}>
              ${barIcon("reset")}
            </button>`
          : html`<span class="end" aria-hidden="true"></span>`}`,
      this.help(row, mac)
    );
  }

  private defaultValue(row: ShortcutRow, mac: boolean): string {
    const first = defaultBindings(row.ids[0], mac)[0] ?? "";
    return row.digits ? first.replace(/Digit1$/, "Digit") : first;
  }

  private renderLocked(mac: boolean) {
    return lockedKeys(mac).map((l) =>
      findRow(
        "shortcuts",
        l.action,
        this.query,
        html`<nsb-shortcut-field .value=${l.binding} ?mac=${mac} disabled></nsb-shortcut-field
          ><span class="end" role="img" aria-label="Locked: ${l.reason}" title=${l.reason}>${barIcon("lock")}</span>`
      )
    );
  }

  render() {
    const mac = isMac();
    const q = this.query;
    const rows = SHORTCUT_ROWS.filter((r) => !(mac && r.ids.some((id) => MENU_OWNED.has(id))));
    const custom = Object.keys(this.map).some((id) => ACTIONS.some((a) => a.id === id));
    return html`<nsb-section heading="Keyboard shortcuts" sub="Click a shortcut and press the keys you want. Esc cancels, Backspace clears. Changes apply right away.">
        <nsb-card role="region" aria-label="Keyboard shortcuts" heading="Keyboard shortcuts" class=${cardHit("shortcuts", "Keyboard shortcuts", q)} data-setting="Keyboard shortcuts">
          ${cardHeading("shortcuts", "Keyboard shortcuts", q)}
          <nsb-button slot="actions" size="sm" variant="outline" ?disabled=${!custom || this.saving} @click=${() => (this.asking = true)}>Reset all</nsb-button>
          ${rows.map((r) => this.renderRow(r, mac))} ${this.renderLocked(mac)}
        </nsb-card>
      </nsb-section>
      <nsb-dialog
        heading="Reset all keyboard shortcuts?"
        .open=${this.asking}
        @close=${(e: CustomEvent<{ value: string }>) => {
          this.asking = false;
          if (e.detail.value === "confirm") this.resetAll();
        }}
      >
        Every shortcut goes back to its default.
        <nsb-button slot="actions" data-close="cancel">Cancel</nsb-button>
        <nsb-button slot="actions" variant="filled" data-close="confirm">Reset all</nsb-button>
      </nsb-dialog>`;
  }
}

customElements.define("nsb-settings-shortcuts", NsbSettingsShortcuts);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-settings-shortcuts": NsbSettingsShortcuts;
  }
}
