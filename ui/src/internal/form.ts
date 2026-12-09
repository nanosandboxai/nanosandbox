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

/** Mark the control invalid with `message` (or valid when empty). */
export function setValidity(internals: ElementInternals | null, message: string): void {
  if (!internals || typeof internals.setValidity !== "function") return;
  if (message) internals.setValidity({ customError: true }, message);
  else internals.setValidity({});
}

/** Fire the kit's typed `change` / `input` events (bubbling, composed). */
export function emit<T>(el: HTMLElement, type: "change" | "input", detail: T): void {
  el.dispatchEvent(new CustomEvent<T>(type, { detail, bubbles: true, composed: true }));
}
