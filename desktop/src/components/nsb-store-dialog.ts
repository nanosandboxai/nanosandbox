import { LitElement, css, html, nothing } from "lit";
import { live } from "lit/directives/live.js";
import { notify } from "../notices";
import { errorText } from "../errors";
import { boxSizing } from "../styles/shared";
import { RULES, fieldRules, problem } from "../validation";
import { validVariable } from "../env-vars";
import { storeSave } from "../ipc/env";
import type { StoreEntry } from "../ipc/bindings/StoreEntry";
import type { StoreKind } from "../ipc/bindings/StoreKind";
import type { StoreList } from "../ipc/bindings/StoreList";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/dialog";
import "@nanosandbox/ui/row";
import "@nanosandbox/ui/segmented";
import "@nanosandbox/ui/switch";
import "@nanosandbox/ui/text-field";
import type { NsbSwitch } from "@nanosandbox/ui/switch";
import type { NsbTextField, ValueDetail } from "@nanosandbox/ui/text-field";
import { settingsStyles } from "./settings.styles";

/** `nsb-store-saved` (bubbling, composed): the entry as saved, and its whole store. */
export interface StoreSavedDetail {
  entry: StoreEntry;
  list: StoreList;
}

/** What the dialog edits (a secret's value is never kept here: it is read from the field once). */
interface Form {
  /** `null` adds an entry. */
  id: string | null;
  name: string;
  variable: string;
  /** Variable was typed in (or the entry exists): it no longer follows Name. */
  variableTouched: boolean;
  /** An Environment value (shown, pre-filled on Edit). */
  plain: string;
  /** A secret value was typed (Add needs one). */
  secretTyped: boolean;
  /** The typed secret value breaks its rule. */
  secretBad: boolean;
  default: boolean;
  error: string;
}

const EMPTY: Form = { id: null, name: "", variable: "", variableTouched: false, plain: "", secretTyped: false, secretBad: false, default: false, error: "" };

const KINDS = [
  { value: "secret", label: "Secret" },
  { value: "env", label: "Variable" }
];

/** "secret" / "variable": what one entry of `kind` is called. */
export function entryNoun(kind: StoreKind): string {
  return kind === "secret" ? "secret" : "variable";
}

/**
 * The Add / Edit dialog of a store entry (Secrets, Environment; sketch 5g):
 * Name, Variable (it copies the Name while untouched and the Name is a
 * valid variable name), Value (Secrets: a password field, never shown,
 * blank on Edit keeps it; Environment: text, pre-filled) and *Default for
 * all sandboxes*. It saves through `store_save` itself, so the store pages
 * and the sandbox picker share it: on success it closes, drops the typed
 * value, notifies "<name> added" / "<name> saved" and fires
 * `nsb-store-saved` ({@link StoreSavedDetail}); a refusal stays inside it.
 *
 * Properties: `kind` (`"secret"` | `"env"`), `store` (the secret store's name), `both` (a new
 * entry may be either: the form asks which, a secret first).
 * Methods: {@link NsbStoreDialog.openAdd}, {@link NsbStoreDialog.openEdit}.
 */
export class NsbStoreDialog extends LitElement {
  static properties = {
    kind: {},
    store: {},
    both: { type: Boolean },
    open: { state: true },
    form: { state: true },
    busy: { state: true }
  };

  kind: StoreKind = "env";
  store = "encrypted secret store";
  both = false;
  open = false;
  form: Form = EMPTY;
  busy = false;

  static styles = [
    boxSizing,
    settingsStyles,
    css`
      nsb-dialog {
        --dialog-width: 560px;
      }
      .notice.in-form {
        margin-top: 8px;
      }
    `
  ];

  private get secret(): boolean {
    return this.kind === "secret";
  }

  /** Open on a new entry; `name` pre-fills Name (and Variable, when it is one). */
  openAdd(name = ""): void {
    if (this.both) this.kind = "secret";
    this.form = { ...EMPTY, name, variable: validVariable(name) ? name : "" };
    this.clearValue();
    this.open = true;
  }

  /** Open on `entry` (a secret's value is never filled in). */
  openEdit(entry: Pick<StoreEntry, "id" | "name" | "variable" | "value" | "default">): void {
    this.form = { ...EMPTY, id: entry.id, name: entry.name, variable: entry.variable, variableTouched: true, plain: entry.value ?? "", default: entry.default };
    this.clearValue();
    this.open = true;
  }

  /** Open on an entry of `kind`. */
  openEditOf(kind: StoreKind, entry: Pick<StoreEntry, "id" | "name" | "variable" | "value" | "default">): void {
    this.kind = kind;
    this.openEdit(entry);
  }

  private setKind(kind: string): void {
    if (kind !== "secret" && kind !== "env") return;
    // A typed value stays in the field.
    const typed = this.valueField()?.value ?? "";
    this.kind = kind;
    this.patch({ plain: typed, secretTyped: typed !== "", secretBad: problem(typed, RULES.secretValue) !== "" });
    void this.updateComplete.then(() => {
      const field = this.valueField();
      if (field && this.secret) field.value = typed;
    });
  }

  private patch(p: Partial<Form>): void {
    this.form = { ...this.form, ...p, error: "" };
  }

  private valueField(): NsbTextField | null {
    return this.renderRoot.querySelector<NsbTextField>("nsb-text-field.value");
  }

  private clearValue(): void {
    const f = this.valueField();
    if (f) f.value = "";
  }

  private closed(): void {
    this.open = false;
    this.clearValue();
  }

  private nameChanged(name: string): void {
    if (this.form.variableTouched) this.patch({ name });
    else this.patch({ name, variable: validVariable(name) ? name : "" });
  }

  /** Why Save is off ("" when it can run). */
  private invalid(): boolean {
    const f = this.form;
    if (problem(f.name, RULES.entryName) !== "" || problem(f.variable, RULES.entryVariable) !== "") return true;
    if (this.secret) return f.secretBad || (f.id === null && !f.secretTyped);
    return problem(f.plain, RULES.envValue) !== "";
  }

  /** Read the value once, send it, close on success; a refusal stays in the dialog. */
  async submit(): Promise<void> {
    if (this.busy || this.invalid()) return;
    const f = this.form;
    const field = this.valueField();
    const typed = field?.value ?? "";
    // A secret left blank on Edit keeps its stored value.
    const value = this.secret ? (f.id !== null && typed === "" ? null : typed) : f.plain;
    this.busy = true;
    try {
      const list = await storeSave(this.kind, { id: f.id, name: f.name, variable: f.variable, value, default: f.default });
      if (field) field.value = "";
      this.open = false;
      notify({ tone: "success", title: `${f.name} ${f.id === null ? "added" : "saved"}`, source: this.secret ? "secrets" : "environment" });
      const entry = list.entries.find((e) => e.name === f.name);
      if (entry) this.dispatchEvent(new CustomEvent<StoreSavedDetail>("nsb-store-saved", { detail: { entry, list }, bubbles: true, composed: true }));
    } catch (err) {
      this.form = { ...this.form, error: errorText(err) };
    } finally {
      this.busy = false;
    }
  }

  /** Enter in a kit field saves (its input is in the field's shadow root). */
  private enter(e: KeyboardEvent): void {
    if (e.key !== "Enter" || e.isComposing || e.keyCode === 229) return;
    e.preventDefault();
    void this.submit();
  }

  render() {
    const f = this.form;
    const add = f.id === null;
    const noun = entryNoun(this.kind);
    const heading = add ? `Add ${noun}` : `Edit ${f.name}`;
    const about = this.secret ? `Stored in the app's ${this.store}. The value is never shown again.` : "Saved as plain text with the app's settings.";
    const valueHelp = this.secret ? (add ? "Never shown again" : "Never shown; leave blank to keep it") : "Plain text, shown in the list";
    return html`<nsb-dialog heading=${heading} .open=${this.open} @close=${() => this.closed()}>
      ${about}
      <div slot="body">
        ${this.both && add
          ? html`<nsb-row label="Kind" help=${this.secret ? "The value is encrypted and never shown again" : "The value stays visible here"}>
              <nsb-segmented label="Kind" .options=${KINDS} .value=${this.kind} @change=${(e: CustomEvent<ValueDetail>) => this.setKind(e.detail.value)}></nsb-segmented>
            </nsb-row>`
          : nothing}
        <nsb-row label="Name" help=${`A label for this ${noun}, e.g. ${this.secret ? "work-openai" : "staging-api"}`}>
          <nsb-text-field
            class="name"
            mono
            autofocus
            placeholder=${this.secret ? "work-openai" : "staging-api"}
            ${fieldRules(RULES.entryName)}
            .value=${live(f.name)}
            @input=${(e: CustomEvent<ValueDetail>) => this.nameChanged(e.detail.value)}
            @keydown=${(e: KeyboardEvent) => this.enter(e)}
          ></nsb-text-field>
        </nsb-row>
        <nsb-row label="Variable" help="The environment variable it sets">
          <nsb-text-field
            class="variable"
            mono
            placeholder="MY_VARIABLE"
            ${fieldRules(RULES.entryVariable)}
            .value=${live(f.variable)}
            @input=${(e: CustomEvent<ValueDetail>) => this.patch({ variable: e.detail.value, variableTouched: true })}
            @keydown=${(e: KeyboardEvent) => this.enter(e)}
          ></nsb-text-field>
        </nsb-row>
        <nsb-row label="Value" help=${valueHelp}>
          ${this.secret
            ? html`<nsb-text-field
                class="value"
                mono
                type="password"
                autocomplete="off"
                placeholder=${add ? "Value" : "Unchanged"}
                ${fieldRules(RULES.secretValue)}
                @input=${(e: CustomEvent<ValueDetail>) => this.patch({ secretTyped: e.detail.value !== "", secretBad: problem(e.detail.value, RULES.secretValue) !== "" })}
                @keydown=${(e: KeyboardEvent) => this.enter(e)}
              ></nsb-text-field>`
            : html`<nsb-text-field
                class="value"
                mono
                type="text"
                autocomplete="off"
                placeholder="Value"
                ${fieldRules(RULES.envValue)}
                .value=${live(f.plain)}
                @input=${(e: CustomEvent<ValueDetail>) => this.patch({ plain: e.detail.value })}
                @keydown=${(e: KeyboardEvent) => this.enter(e)}
              ></nsb-text-field>`}
        </nsb-row>
        <nsb-row label="Default for all sandboxes" help="Every sandbox gets it unless it unticks it">
          <nsb-switch .checked=${live(f.default)} @change=${(e: Event) => this.patch({ default: (e.currentTarget as NsbSwitch).checked })}></nsb-switch>
        </nsb-row>
        ${f.error ? html`<div class="notice in-form" role="alert">${f.error}</div>` : nothing}
      </div>
      <nsb-button slot="actions" data-close="cancel">Cancel</nsb-button>
      <nsb-button slot="actions" variant="filled" ?loading=${this.busy} ?disabled=${this.busy || this.invalid()} @click=${() => void this.submit()}>${add ? `Add ${noun}` : "Save"}</nsb-button>
    </nsb-dialog>`;
  }
}

customElements.define("nsb-store-dialog", NsbStoreDialog);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-store-dialog": NsbStoreDialog;
  }
}
