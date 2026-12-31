/**
 * Form association for value-holding controls (`static formAssociated = true`).
 * Environments without ElementInternals (older engines, partial DOMs such as
 * happy-dom) get `null` and the control still works, just outside forms.
 */
export function internalsFor(el: HTMLElement): ElementInternals | null {
  if (typeof el.attachInternals !== "function") return null;
  try {
    return el.attachInternals();
  } catch (err) {
    // attachInternals throws when the element is not form-associated in this
    // engine; degrade to a plain control.
    console.debug("@nanosandbox/ui: no ElementInternals", err);
    return null;
  }
}

/** Set the submitted value, when the engine supports it. */
export function setFormValue(internals: ElementInternals | null, value: string | null): void {
  if (internals && typeof internals.setFormValue === "function") internals.setFormValue(value);
}

/** What a control reports as its validity: no flag set means valid. */
export interface Validation {
  flags: ValidityStateFlags;
  message: string;
  /** Where the browser anchors its validation bubble (inside the shadow root). */
  anchor?: HTMLElement;
}

export const VALID: Validation = { flags: {}, message: "" };

/** True when no validity flag is raised. */
export const isValid = (v: Validation) => !Object.values(v.flags).some(Boolean);

/** Push `v` to ElementInternals, when the engine supports it. */
export function setValidity(internals: ElementInternals | null, v: Validation): void {
  if (!internals || typeof internals.setValidity !== "function") return;
  if (isValid(v)) internals.setValidity({});
  else internals.setValidity(v.flags, v.message, v.anchor);
}

/** Fire the kit's typed `change` / `input` events (bubbling, composed). */
export function emit<T>(el: HTMLElement, type: "change" | "input" | "pick", detail: T): void {
  el.dispatchEvent(new CustomEvent<T>(type, { detail, bubbles: true, composed: true }));
}
