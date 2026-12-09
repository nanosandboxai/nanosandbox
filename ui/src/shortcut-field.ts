import { css, html, nothing } from "lit";
import { emit } from "./internal/form";
import { FormElement } from "./internal/form-element";
import { tokens } from "./internal/styles";
import type { ValueDetail } from "./text-field";

/** Modifiers in a binding's canonical order. */
const MODS = ["Meta", "Ctrl", "Alt", "Shift"];
/** macOS draws them as ⌃⌥⇧⌘, in that order. */
const MAC = ["Ctrl", "Alt", "Shift", "Meta"];
const NAMES: Record<string, string> = { Digit: "1–9", BracketLeft: "[", BracketRight: "]", Slash: "/", Minus: "-", Equal: "=" };

/**
 * The key caps of binding `value` ("Meta+Shift+KeyK"): ⌃⌥⇧⌘ glyphs and ⏎
 * on macOS, words elsewhere; `[]` for "" (unbound).
 */
export function shortcutParts(value: string, mac: boolean): string[] {
  if (!value) return [];
  const parts = value.split("+");
  const code = parts.pop() ?? "";
  const key = NAMES[code] ?? (mac && code === "Enter" ? "⏎" : code.replace(/^(Key|Digit)/, ""));
  return [...(mac ? MAC : MODS).flatMap((m, i) => (parts.includes(m) ? [mac ? "⌃⌥⇧⌘"[i] : m] : [])), key];
}

/** `value` as text: "⇧⌘K" on macOS, "Ctrl+Shift+K" elsewhere. */
export function shortcutText(value: string, mac: boolean): string {
  return shortcutParts(value, mac).join(mac ? "" : "+");
}

/**
 * `<nsb-shortcut-field>`: a keyboard shortcut, `--nsb-control-width` wide
 * (280 px), drawn as key caps (`mac`: ⌃⌥⇧⌘ glyphs). Click, Enter or Space
 * records: the next key combination is taken (its keydown is prevented and
 * stopped, so the app does not act on it); Esc cancels, Backspace / Delete
 * clears (unbound, ""), Tab leaves. `check(combo)` returns why a combination
 * is refused ("" = allowed): the reason is shown and recording goes on.
 * `digits`: only the modifiers are picked, with any digit 1–9 (value
 * "Meta+Digit", drawn ⌘1–9). The value is canonical: modifiers in the order
 * Meta, Ctrl, Alt, Shift, then the key's `KeyboardEvent.code` ("KeyK",
 * "Digit1", "Enter", "BracketRight"); a letter is the one `e.key` types
 * (layout-aware: "KeyW" is the key typing w), other keys are physical.
 * Fires `change` with `{ value }`. `label` is the accessible name (`nsb-row`
 * fills it in). Form-associated: submits the value, resets to its first value.
 */
export class NsbShortcutField extends FormElement {
  static properties = {
    value: {},
    label: {},
    mac: { type: Boolean },
    digits: { type: Boolean },
    check: { attribute: false },
    recording: { state: true },
    refused: { state: true }
  };

  value = "";
  /** Accessible name. */
  label = "";
  /** Draw macOS glyphs. */
  mac = false;
  /** Pick modifiers for the digits 1–9. */
  digits = false;
  /** Why `combo` is refused ("" = allowed). */
  check: ((combo: string) => string) | null = null;
  recording = false;
  refused = "";

  private defaultValue = "";

  static styles = [
    tokens,
    FormElement.formStyles,
    css`
      :host {
        display: inline-flex;
        width: var(--_control-w);
        min-width: 0;
        vertical-align: middle;
      }
      :host([hidden]) {
        display: none;
      }
      .f {
        display: flex;
        flex: 1;
        align-items: center;
        gap: 4px;
        height: 28px;
        padding: 0 10px;
        border: 1px solid var(--_border);
        border-radius: var(--_r-sm);
        background: var(--_bg-input);
        color: var(--_text);
        font: 12px/1 var(--_sans);
        cursor: pointer;
        outline: none;
      }
      .f:hover {
        border-color: var(--_border-strong);
      }
      .f:focus-visible,
      .f[aria-pressed="true"] {
        border-color: var(--_border-focus);
        box-shadow: 0 0 0 3px rgba(var(--_accent-rgb), 0.14);
      }
      :host([disabled]) .f,
      :host(:disabled) .f {
        opacity: var(--_disabled);
        pointer-events: none;
      }
      kbd {
        padding: 0 5px;
        border: 1px solid var(--_border-strong);
        border-radius: var(--_r-xs);
        background: var(--_bg-elevated);
        font: 11px/18px var(--_mono);
      }
      .m {
        color: var(--_text-muted);
      }
      .e {
        color: var(--_err);
      }
    `
  ];

  protected formValue(): string | null {
    return this.value || null;
  }

  protected takeDefaults(): void {
    this.defaultValue = this.value;
  }

  protected restoreDefaults(): void {
    this.value = this.defaultValue;
  }

  /** Start recording (no-op while disabled). */
  record(): void {
    if (!this.isDisabled) this.recording = true;
  }

  private readonly stop = (): void => {
    this.recording = false;
    this.refused = "";
  };

  private take(value: string): void {
    this.stop();
    this.value = value;
    emit<ValueDetail>(this, "change", { value });
  }

  private onKey(e: KeyboardEvent): void {
    const held = [e.metaKey, e.ctrlKey, e.altKey, e.shiftKey];
    const plain = !held.includes(true);
    if (!this.recording) {
      if (e.key === "Enter" || e.key === " ") {
        e.preventDefault();
        this.record();
      }
      return;
    }
    if (plain && e.key === "Tab") return this.stop();
    e.preventDefault();
    e.stopPropagation();
    if (plain && e.key === "Escape") return this.stop();
    if (plain && (e.key === "Backspace" || e.key === "Delete")) return this.take("");
    if (["Meta", "Control", "Alt", "Shift", "OS"].includes(e.key)) return;
    let code = /^[a-z]$/i.test(e.key) ? "Key" + e.key.toUpperCase() : e.code;
    if (this.digits) {
      if (!/^Digit[1-9]$/.test(code)) {
        this.refused = "Press modifiers with a digit 1–9";
        return;
      }
      code = "Digit";
    }
    const combo = [...MODS.filter((_, i) => held[i]), code].join("+");
    const why = this.check?.(combo);
    if (why) this.refused = why;
    else this.take(combo);
  }

  render() {
    const caps = shortcutParts(this.value, this.mac);
    const text = this.refused || (this.recording ? "Press keys" : caps.length ? shortcutText(this.value, this.mac) : "Not set");
    return html`<div
        class="f"
        part="control"
        role="button"
        tabindex=${this.isDisabled ? "-1" : "0"}
        aria-pressed=${String(this.recording)}
        aria-disabled=${this.isDisabled ? "true" : nothing}
        aria-label=${this.label ? `${this.label}, ${text}` : text}
        aria-describedby=${this.describedBy()}
        @click=${this.record}
        @keydown=${this.onKey}
        @blur=${this.stop}
      >
        ${this.recording || !caps.length
          ? html`<span class=${this.refused ? "e" : "m"} aria-live="polite">${text}</span>`
          : caps.map((c) => html`<kbd>${c}</kbd>`)}
      </div>${this.descriptionNode()}`;
  }
}

customElements.define("nsb-shortcut-field", NsbShortcutField);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-shortcut-field": NsbShortcutField;
  }
}
