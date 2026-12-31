import { html, nothing } from "lit";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/dialog";
import type { AddOn } from "../addon";

/** The add-on's dialog under its own name, so that it can't pass for the app's. */
export function renderAddOnDialog(addon: AddOn) {
  const dialog = addon.dialog;
  return html`<nsb-dialog class="addon" heading=${dialog?.title ?? ""} .open=${!!dialog} @close=${() => addon.closeDialog()}>
    ${dialog?.text}
    ${dialog ? html`<span slot="body" class="from">From the add-on ${addon.view?.name}</span>` : nothing}
    ${dialog?.buttons.length === 0 ? html`<nsb-button slot="actions" data-close>Close</nsb-button>` : nothing}
    ${dialog?.buttons.map((b) => html`<nsb-button slot="actions" @click=${() => addon.choose(b.item)}>${b.label}</nsb-button>`)}
  </nsb-dialog>`;
}
