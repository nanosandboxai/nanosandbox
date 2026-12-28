import type { PropertyDeclarations } from "lit";
import { VALID, emit, type Validation } from "./form";
import { FormElement } from "./form-element";

/**
 * What a text field holds. Each kind blocks the characters it cannot
 * contain while typing (pasted text is filtered) and checks its shape:
 * `integer` digits; `decimal` digits and `.`; `name` `[A-Za-z0-9._-]`;
 * `env-name` `[A-Za-z_][A-Za-z0-9_]*`; `git-ref` no whitespace or
 * `~ ^ : ? * [ \`; `path` no control characters; `url` an http(s) URL with
 * no spaces; `text` anything (the default).
 */
export type InputKind = "text" | "integer" | "decimal" | "name" | "env-name" | "git-ref" | "path" | "url";

/** What a field's value is checked against (see {@link fieldProblem}). */
export interface FieldRules {
  kind?: InputKind;
  required?: boolean;
  maxlength?: number;
  min?: number;
  max?: number;
  /** For `decimal`, the value must be a multiple of it (from `min`). */
  step?: number;
  /** Field-specific rule: the reason the value is wrong, "" when it is fine. */
  validate?: (value: string) => string;
}

/** Allowed character and the short hint naming them, per kind. */
const CHARS: Partial<Record<InputKind, [RegExp, string]>> = {
  integer: [/[\d-]/, "digits only"],
  decimal: [/[\d.-]/, "digits and one . only"],
  name: [/[\w.-]/, "letters, digits, . _ - only"],
  "env-name": [/\w/, "letters, digits and _ only"],
  "git-ref": [/[^\s~^:?*[\\\x00-\x1f\x7f]/, "no spaces or ~ ^ : ? * [ \\"],
  path: [/[^\x00-\x1f\x7f]/, "no control characters"],
  url: [/\S/, "no spaces"]
};

/**
 * `text` with the characters `kind` cannot hold left out (`-` only when
 * `negative`). A `decimal` takes `,` as its separator (`2,5` → `2.5`) and
 * keeps one: the first, or none when `dot` (the rest of the field has one).
 */
export function keepChars(kind: InputKind, text: string, negative = true, dot = false): string {
  const rule = CHARS[kind]?.[0];
  if (!rule) return text;
  if (kind === "decimal") text = text.replace(/,/g, ".");
  let out = "";
  for (const c of text) {
    if (!rule.test(c) || (!negative && c === "-")) continue;
    if (kind === "decimal" && c === ".") {
      if (dot) continue;
      dot = true;
    }
    out += c;
  }
  return out;
}

/** Why `value` breaks `rules` ("" when it does not): required, shape, length, range, step, then `validate`. */
export function fieldProblem(value: string, rules: FieldRules): string {
  const { kind = "text", min, max, step } = rules;
  if (value === "") return rules.required ? "Fill in this field." : (rules.validate?.(value) ?? "");
  const hint = CHARS[kind]?.[1];
  const n = Number(value);
  let m = "";
  if (kind === "integer" && !/^-?\d+$/.test(value)) m = "Enter a whole number";
  else if (kind === "decimal" && !/^-?(\d+\.?\d*|\.\d+)$/.test(value)) m = "Enter a number";
  else if (hint && keepChars(kind, value) !== value) m = hint[0].toUpperCase() + hint.slice(1);
  else if (kind === "env-name" && /^\d/.test(value)) m = "Start with a letter or _";
  else if (kind === "url" && !/^https?:\/\/[^/]/.test(value)) m = "Enter a full URL (https://…)";
  else if (rules.maxlength !== undefined && value.length > rules.maxlength) m = `Use at most ${rules.maxlength} characters`;
  else if (kind === "integer" || kind === "decimal") {
    const f = (x: number) => x.toLocaleString("en-US", { maximumFractionDigits: 6 });
    if (min !== undefined && max !== undefined && (n < min || n > max)) m = `Use a value from ${f(min)} to ${f(max)}`;
    else if (min !== undefined && n < min) m = `Use at least ${f(min)}`;
    else if (max !== undefined && n > max) m = `Use at most ${f(max)}`;
    else if (kind === "decimal" && step && !Number.isInteger(Number(((n - (min ?? 0)) / step).toFixed(6)))) m = `Use steps of ${f(step)}`;
  }
  return m || (rules.validate?.(value) ?? "");
}

const ENDS = ["pointerup", "pointercancel"] as const;
/** A button of the pointer is down. */
let pressed = false;
window.addEventListener("pointerdown", () => (pressed = true), true);
for (const end of ENDS) window.addEventListener(end, () => (pressed = false), true);

/**
 * Base of the kit's text inputs (`nsb-text-field`, `nsb-combobox`): `value`,
 * `error`, `kind`, `maxlength` and the `validate` hook. Disallowed characters
 * are blocked while typing (`beforeinput`, never during IME composition);
 * pasted or dropped text is filtered and a short note says what was left
 * out. The rule message ({@link fieldProblem}) shows under the field once
 * it was left (blur) or `reportValidity()` ran (which draws no browser
 * bubble: the message is under the field); validity always follows it,
 * so a form refuses to submit. `error` (set by the app) wins over it.
 */
export abstract class KindField extends FormElement {
  static properties: PropertyDeclarations = {
    value: {},
    error: { reflect: true },
    kind: { reflect: true },
    maxlength: { type: Number },
    validate: { attribute: false },
    touched: { state: true },
    note: { state: true }
  };

  value = "";
  /** Error message; non-empty marks the field invalid. */
  error = "";
  kind: InputKind = "text";
  maxlength: number | undefined = undefined;
  /** Field-specific rule: the reason `value` is wrong, "" when it is fine. */
  validate: ((value: string) => string) | undefined = undefined;
  /** Left once (blur) or reported: the rule message shows. */
  touched = false;
  /** "Some characters were left out" after a filtered paste. */
  note = "";

  /**
   * The field was left (blur). When a press on something else did it, the message
   * waits for the end of that click: it moves what is below and, in a centred
   * dialog, above it, and a button that goes from under the pointer gets no click.
   */
  protected left(): void {
    if (!pressed) {
      this.touched = true;
      return;
    }
    const over = new AbortController();
    const show = () => {
      over.abort();
      setTimeout(() => (this.touched = true));
    };
    for (const end of ENDS) window.addEventListener(end, show, { signal: over.signal });
  }

  /** The kind that applies (a number field without one is `decimal`). */
  protected effectiveKind(): InputKind {
    return this.kind;
  }

  /** The rules the value is checked against. */
  protected rules(): FieldRules {
    return { kind: this.effectiveKind(), required: this.required, maxlength: this.maxlength, validate: this.validate };
  }

  /** May the value hold a `-`? */
  protected negative(): boolean {
    return true;
  }

  /** The current rule message ("" when the value is fine). */
  get problem(): string {
    return fieldProblem(this.value, this.rules());
  }

  /** The message under the field: `error`, else the rule message once touched. */
  protected shownError(): string {
    return this.error || (this.touched ? this.problem : "");
  }

  protected get inputEl(): HTMLInputElement | HTMLTextAreaElement | null {
    return this.renderRoot?.querySelector("input,textarea") ?? null;
  }

  protected validation(): Validation {
    const message = this.error || this.problem;
    if (!message) return VALID;
    const flags = !this.error && this.required && this.value === "" ? { valueMissing: true } : { customError: true };
    return { flags, message, anchor: this.inputEl ?? undefined };
  }

  /** Show the message under the field (not the browser's bubble); false when invalid. */
  reportValidity(): boolean {
    this.touched = true;
    return this.checkValidity();
  }

  /**
   * Typing, pasting, dropping: refuse an insert the kind cannot hold, or
   * insert what is left of it (a decimal's `,` as `.`) through
   * `execCommand("insertText")`, so native undo (⌘Z) keeps working: a typed
   * key at once, a longer insert (paste, drop, fill) right after the event
   * (Chromium drops a nested execCommand's edit inside it), so after a
   * filtered paste, drop or fill the value lands one task later (tests wait:
   * `expect.poll` / `toHaveValue`). Without execCommand, when it refuses, or
   * when the field lost the focus meanwhile, the text is set directly, with
   * no undo step. A dropped separator or a multi-character insert gets the note.
   */
  protected onBeforeInput(e: InputEvent): void {
    const d = e.data ?? e.dataTransfer?.getData("text/plain") ?? null;
    const input = this.inputEl;
    if (e.isComposing || !d || !input || e.inputType === "insertCompositionText") return;
    const v = input.value;
    const s = input.selectionStart ?? v.length;
    const end = input.selectionEnd ?? v.length;
    const kind = this.effectiveKind();
    const kept = keepChars(kind, d, this.negative(), (v.slice(0, s) + v.slice(end)).includes("."));
    if (kept === d) return;
    e.preventDefault();
    const note = kept.length < d.length && (d.length > 1 || /[.,]/.test(d));
    const typed = d.length === 1 && e.inputType === "insertText";
    if (!kept || (typed && document.execCommand?.("insertText", false, kept))) {
      // After the insert (its `input` clears the note).
      if (note) this.note = this.leftOut();
    } else if (typeof document.execCommand === "function" && input.selectionStart !== null) {
      setTimeout(() => this.insert(input, kept, s, end, note), 0);
    } else this.insert(input, kept, s, end, note, false);
  }

  /**
   * Put `text` over `start`–`end`: as an undoable edit when `undoable` and
   * the input still has the focus (focus is never taken back), else directly.
   */
  private insert(input: HTMLInputElement | HTMLTextAreaElement, text: string, start: number, end: number, note: boolean, undoable = true): void {
    if (!input.isConnected) return;
    const root = input.getRootNode();
    undoable &&= (root instanceof ShadowRoot || root instanceof Document) && root.activeElement === input;
    if (undoable) input.setSelectionRange(start, end);
    if (!(undoable && document.execCommand("insertText", false, text))) {
      input.setRangeText(text, start, end, "end");
      this.take(input);
    }
    if (note) this.note = this.leftOut();
  }

  private leftOut(): string {
    return `Some characters were left out (${CHARS[this.effectiveKind()]?.[1]})`;
  }

  /** Read the native input's text (filtered), store it and report `input`; false while composing. */
  protected take(input: HTMLInputElement | HTMLTextAreaElement, composing = false): boolean {
    if (composing) return false;
    const v = input.value;
    const kept = keepChars(this.effectiveKind(), v, this.negative());
    this.note = "";
    if (kept !== v) {
      const at = Math.max(0, (input.selectionStart ?? v.length) - (v.length - kept.length));
      input.value = kept;
      input.setSelectionRange(at, at);
      // `2,5` → `2.5` drops nothing: no note.
      if (kept.length < v.length) this.note = this.leftOut();
    }
    this.value = kept;
    emit(this, "input", { value: kept });
    return true;
  }
}
