import { html } from "lit";
import type { RuntimeAction, RuntimeConfirm } from "../runtime-actions";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/dialog";

/**
 * The confirm for Restart runtime (while sandboxes run) and Repair
 * installation: the kit dialog; `closed(action)` when its confirm button closed
 * it, `closed(null)` otherwise. `ask` stays set while the dialog fades out;
 * `open` drives it.
 */
export function renderRuntimeConfirm(ask: RuntimeConfirm | null, open: boolean, closed: (action: RuntimeAction | null) => void) {
  return html`<nsb-dialog
    class="runtime-confirm"
    heading=${ask?.heading ?? ""}
    .open=${open}
    @close=${(e: CustomEvent<{ value: string }>) => closed(e.detail.value === "confirm" && ask ? ask.action : null)}
  >
    ${ask?.body ?? ""}
    <nsb-button slot="actions" data-close="cancel">Cancel</nsb-button>
    <nsb-button slot="actions" variant="filled" data-close="confirm">${ask?.confirm ?? ""}</nsb-button>
  </nsb-dialog>`;
}
