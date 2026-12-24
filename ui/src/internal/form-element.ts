import { LitElement, css, html, nothing, type PropertyDeclarations, type PropertyValues } from "lit";
import { VALID, internalsFor, isValid, setFormValue, setValidity, type Validation } from "./form";
import { uid } from "./ids";

/**
 * Base of every value-holding kit control: a form-associated custom element
 * (ElementInternals where the engine has it) with `name`, `disabled`,
 * `required`, reset to the value it had when first connected, disabled by a
 * `<fieldset disabled>`, validity (`checkValidity` / `reportValidity`) and a
 * `description` that is announced as the control's description.
 */
export abstract class FormElement extends LitElement {
  static formAssociated = true;
  static shadowRootOptions = { ...LitElement.shadowRootOptions, delegatesFocus: true };

  static properties: PropertyDeclarations = {
    name: { reflect: true },
    disabled: { type: Boolean, reflect: true },
    required: { type: Boolean, reflect: true },
    description: {},
    formDisabled: { state: true }
  };

  name = "";
  disabled = false;
  required = false;
  /** Extra description (aria-describedby); `nsb-row` passes its help text. */
  description = "";
  /** Disabled by an ancestor `<fieldset disabled>` (formDisabledCallback). */
  formDisabled = false;

  protected readonly internals = internalsFor(this);
  protected readonly descId = uid("desc");
  private defaultsTaken = false;

  /** Shared styles: the visually hidden description. */
  static formStyles = css`
    .sr {
      position: absolute;
      width: 1px;
      height: 1px;
      overflow: hidden;
      clip-path: inset(50%);
      white-space: nowrap;
    }
  `;

  /** Disabled by its own attribute or by a disabled fieldset. */
  get isDisabled(): boolean {
    return this.disabled || this.formDisabled;
  }

  /** The owning form, when the engine supports form association. */
  get form(): HTMLFormElement | null {
    return this.internals?.form ?? null;
  }

  /** The current validation message ("" when valid). */
  get validationMessage(): string {
    const v = this.validation();
    return isValid(v) ? "" : v.message;
  }

  /** The value submitted with the form (null: nothing). */
  protected abstract formValue(): string | null;
  /** Remember the current value as the default (first connect). */
  protected abstract takeDefaults(): void;
  /** Go back to the default value (form reset). */
  protected abstract restoreDefaults(): void;
  /** The control's validity; valid by default. */
  protected validation(): Validation {
    return VALID;
  }

  connectedCallback(): void {
    super.connectedCallback();
    if (this.defaultsTaken) return;
    this.defaultsTaken = true;
    this.takeDefaults();
  }

  protected updated(changed: PropertyValues<this>): void {
    super.updated(changed);
    setFormValue(this.internals, this.formValue());
    setValidity(this.internals, this.validation());
  }

  formResetCallback(): void {
    this.restoreDefaults();
  }

  formDisabledCallback(disabled: boolean): void {
    this.formDisabled = disabled;
  }

  /**
   * Focus the inner text input like a native one (caret at the end): the
   * host's delegated focus would select all of its text, so a prefilled
   * field (the palette's "/") would be replaced by the next keystroke.
   */
  focus(options?: FocusOptions): void {
    const input = this.renderRoot?.querySelector<HTMLInputElement>("input,textarea");
    if (!input) return super.focus(options);
    input.focus(options);
    // WebKit may still select all: put the caret at the end (the kit's
    // inputs are text / password / search types, which all have a selection).
    const n = input.value.length;
    input.setSelectionRange(n, n);
  }

  checkValidity(): boolean {
    if (this.internals && typeof this.internals.checkValidity === "function") return this.internals.checkValidity();
    return isValid(this.validation());
  }

  reportValidity(): boolean {
    if (this.internals && typeof this.internals.reportValidity === "function") return this.internals.reportValidity();
    return isValid(this.validation());
  }

  /** aria-describedby ids: `own` (help/error) plus the description. */
  protected describedBy(own?: string): string | typeof nothing {
    const ids = [own, this.description ? this.descId : ""].filter(Boolean).join(" ");
    return ids || nothing;
  }

  /** The hidden description node `describedBy` points at. */
  protected descriptionNode() {
    return this.description ? html`<span class="sr" id=${this.descId}>${this.description}</span>` : nothing;
  }
}
