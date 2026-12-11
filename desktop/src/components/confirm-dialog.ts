import { html } from "lit";
import { live } from "lit/directives/live.js";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/dialog";

/** A destructive action waiting for the user's OK. */
export interface Confirm {
  title: string;
  body: string;
  /** The confirm button's label (e.g. "Kill"). */
  label: string;
  run: () => Promise<void>;
}

/** The notification title when `c` fails: "Remove web?" → "Could not remove web". */
export function failedTitle(c: Confirm): string {
  const what = c.title.replace(/\?$/, "");
  return `Could not ${what.charAt(0).toLowerCase()}${what.slice(1)}`;
}

/** Event a drawer tab fires (bubbling, composed) to ask its host to confirm. */
export const CONFIRM_EVENT = "nsb-confirm";

/** Ask the enclosing view to confirm `c` before running it. */
export function requestConfirm(from: HTMLElement, c: Confirm): void {
  from.dispatchEvent(new CustomEvent<Confirm>(CONFIRM_EVENT, { detail: c, bubbles: true, composed: true }));
}

/** The last confirm each owner showed (drawn during the leave fade). */
const shown = new WeakMap<object, Confirm>();

/**
 * A destructive confirm as the kit's `nsb-dialog` (`tone="danger"`, an
 * alertdialog): the title, the body, **Cancel** and the solid danger
 * `c.label`. Open while `c` is set; Esc, the scrim and Cancel close it with
 * `closed(false)`, the confirm button with `closed(true)`. Focus is trapped
 * and starts on Cancel. Render it once per view (`owner`, usually the view
 * itself) and keep it in the tree (`live`: the dialog may have closed itself
 * since the last render). While it fades out after `c` was cleared it keeps
 * showing the owner's last confirm, so the text never blanks mid-fade.
 */
export function renderConfirmDialog(owner: object, c: Confirm | null, closed: (confirmed: boolean) => void) {
  if (c) shown.set(owner, c);
  const last = c ?? shown.get(owner) ?? null;
  return html`<nsb-dialog
    class="confirm"
    tone="danger"
    heading=${last?.title ?? ""}
    .open=${live(c !== null)}
    @close=${(e: CustomEvent<{ value: string }>) => e.target === e.currentTarget && closed(e.detail.value === "confirm")}
  >
    ${last?.body ?? ""}
    <nsb-button slot="actions" data-close="cancel">Cancel</nsb-button>
    <nsb-button slot="actions" variant="danger" solid data-close="confirm">${last?.label ?? ""}</nsb-button>
  </nsb-dialog>`;
}
