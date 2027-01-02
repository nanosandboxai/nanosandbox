import { html, nothing } from "lit";
import { errorText } from "../errors";
import { live } from "lit/directives/live.js";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/dialog";
import { endsNote } from "./nsb-ends-note";

/** A destructive action waiting for the user's OK. */
export interface Confirm {
  title: string;
  body: string;
  /** What becomes of each kind of thing, where they lose different things. Drawn before `body`, one paragraph each. */
  parts?: readonly { title: string; text: string }[];
  /** The files that end with the runs this ends, and how to copy them first (`endsWith` in `sandboxes.ts`). */
  ends?: readonly string[];
  /** The confirm button's label (e.g. "Kill"). */
  label: string;
  /** `progress` (only with `stay`) updates the dialog's status line. */
  run: (progress?: (text: string) => void) => Promise<void>;
  /**
   * The dialog stays open, busy (persistent, Cancel off, the confirm
   * button loading, `progress` shown), until `run` ends; a thrown error
   * stays in it. Without it the dialog closes at once and the owner
   * notifies a failure.
   */
  stay?: boolean;
  /**
   * A second way to go ahead, drawn as a danger outline button before the
   * solid one (e.g. **Delete** beside **Delete and restart**), or a plain one
   * with `plain` (a way out that loses nothing, e.g. **Start**); its close
   * value is `"alt"`.
   */
  alt?: { label: string; run: () => Promise<void>; plain?: boolean };
}

/** A staying confirm's run: its status line while busy, or its error. */
export interface ConfirmRun {
  busy: string | null;
  error: string;
}

export const CONFIRM_IDLE: ConfirmRun = { busy: null, error: "" };

/**
 * Run a staying confirm: `set` gets the busy status ("Working…", then what
 * `run` reports), then idle on success (`true`: the owner clears the
 * confirm) or the error text on failure (`false`: the dialog keeps it).
 */
export async function runStaying(c: Confirm, set: (state: ConfirmRun) => void): Promise<boolean> {
  set({ busy: "Working…", error: "" });
  try {
    await c.run((text) => set({ busy: text, error: "" }));
    set(CONFIRM_IDLE);
    return true;
  } catch (err) {
    set({ busy: null, error: errorText(err) });
    return false;
  }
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
 * alertdialog): the title, the body, **Cancel**, `c.alt`'s danger outline
 * button when set, and the solid danger `c.label`. Open while `c` is set;
 * Esc, the scrim and Cancel close it with `closed(false, value)`, the
 * confirm button with `closed(true, "confirm")`, the alt button with
 * `closed(false, "alt")`. Focus is trapped
 * and starts on Cancel. Render it once per view (`owner`, usually the view
 * itself) and keep it in the tree (`live`: the dialog may have closed itself
 * since the last render). While it fades out after `c` was cleared it keeps
 * showing the owner's last confirm, so the text never blanks mid-fade.
 * `left` is called once it is gone and the focus went back to what asked.
 */
export function renderConfirmDialog(
  owner: object,
  c: Confirm | null,
  closed: (confirmed: boolean, value: string) => void,
  run: ConfirmRun = CONFIRM_IDLE,
  left: () => void = () => {}
) {
  if (c) shown.set(owner, c);
  const last = c ?? shown.get(owner) ?? null;
  const busy = run.busy !== null;
  // A staying confirm's button does not close the dialog: the owner closes
  // it when the run ends.
  const stay = last?.stay === true;
  return html`<nsb-dialog
    class="confirm"
    tone="danger"
    heading=${last?.title ?? ""}
    ?persistent=${busy}
    .open=${live(c !== null)}
    @closed=${(e: Event) => e.target === e.currentTarget && left()}
    @close=${(e: CustomEvent<{ value: string }>) => e.target === e.currentTarget && closed(e.detail.value === "confirm", e.detail.value)}
  >
    ${last?.parts?.map((p) => html`<p class="part" style="margin: 0 0 10px"><b>${p.title}</b><br />${p.text}</p>`) ?? nothing}${last?.body ?? ""} ${endsNote(last?.ends)}
    ${busy || run.error
      ? html`<div slot="body">
          ${busy ? html`<div class="confirm-status" role="status">${run.busy}</div>` : nothing}
          ${run.error ? html`<div class="notice" role="alert">${run.error}</div>` : nothing}
        </div>`
      : nothing}
    <nsb-button slot="actions" data-close="cancel" ?disabled=${busy}>Cancel</nsb-button>
    ${last?.alt
      ? last.alt.plain
        ? html`<nsb-button slot="actions" class="alt" data-close="alt" ?disabled=${busy}>${last.alt.label}</nsb-button>`
        : html`<nsb-button slot="actions" class="alt" variant="danger" data-close="alt" ?disabled=${busy}>${last.alt.label}</nsb-button>`
      : nothing}
    ${stay
      ? html`<nsb-button slot="actions" variant="danger" solid ?loading=${busy} @click=${() => !busy && closed(true, "confirm")}>${last?.label ?? ""}</nsb-button>`
      : html`<nsb-button slot="actions" variant="danger" solid data-close="confirm">${last?.label ?? ""}</nsb-button>`}
  </nsb-dialog>`;
}
