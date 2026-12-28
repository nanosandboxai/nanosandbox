// The editor drawer's Save / Discard / Cancel, asked from a view the drawer
// is not on (a remove from Sandboxes, closing or quitting the app from any
// view): the same words and buttons as the drawer's own (`nsb-editor-view`
// `.leave`), drawn by the shell so the view that asked stays as it is.
import { html, nothing } from "lit";
import { live } from "lit/directives/live.js";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/dialog";

/** The answer: save, discard, or keep the edits (cancel). */
export type UnsavedAnswer = "save" | "discard" | "cancel";

/** The dialog for the file `name` (`null`: none open), answered with `answer`. */
export function renderUnsavedDialog(name: string | null, answer: (a: UnsavedAnswer) => void) {
  if (name === null) return nothing;
  return html`<nsb-dialog
    class="leave"
    heading=${`Save the changes to ${name}?`}
    .open=${live(true)}
    @close=${(e: CustomEvent<{ value: string }>) => {
      if (e.target !== e.currentTarget) return;
      const v = e.detail.value;
      answer(v === "save" || v === "discard" ? v : "cancel");
    }}
  >
    Your edits are lost if you don't save them.
    <nsb-button slot="actions" data-close="cancel">Cancel</nsb-button>
    <nsb-button slot="actions" variant="danger" data-close="discard">Discard</nsb-button>
    <nsb-button slot="actions" variant="filled" data-close="save">Save</nsb-button>
  </nsb-dialog>`;
}
