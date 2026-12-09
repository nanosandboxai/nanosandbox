import { css, html, nothing } from "lit";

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

/** The scrim + dialog of the views not yet on the kit's `nsb-dialog` (Sandboxes, Secrets, Workspace). */
export function renderConfirm(c: Confirm | null, cancel: () => void, ok: () => void) {
  if (!c) return nothing;
  return html`<div class="scrim" @click=${cancel}>
    <div class="dialog" role="alertdialog" aria-label=${c.title} @click=${(e: Event) => e.stopPropagation()}>
      <h3>${c.title}</h3>
      <p>${c.body}</p>
      <div class="row">
        <button class="btn" @click=${cancel}>Cancel</button>
        <button class="btn danger" @click=${ok}>${c.label}</button>
      </div>
    </div>
  </div>`;
}

export const confirmStyles = css`
  .scrim {
    position: absolute;
    inset: 0;
    background: var(--scrim);
    display: flex;
    justify-content: center;
    align-items: flex-start;
    padding-top: 90px;
    z-index: 5;
  }
  .dialog {
    width: 380px;
    background: var(--bg-surface);
    border: 1px solid var(--border);
    border-radius: 12px;
    padding: 16px 18px;
    box-shadow: 0 24px 60px rgba(0, 0, 0, 0.6);
  }
  .dialog h3 {
    margin: 0 0 6px;
    font-size: 15px;
  }
  .dialog p {
    margin: 0 0 14px;
    color: var(--text-subtle);
    font-size: 12.5px;
  }
  .dialog .row {
    display: flex;
    justify-content: flex-end;
    gap: 8px;
  }
`;
