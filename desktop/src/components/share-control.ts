import { css, html } from "lit";
import { openUrl } from "@tauri-apps/plugin-opener";
import type { RepoChanges } from "../ipc/bindings/RepoChanges";
import { prMenu, prOff } from "../changed-files";
import { barIcon } from "./icons";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/icon-button";
import "@nanosandbox/ui/menu";

/** What the split button's parts do. */
export interface ShareActions {
  /** A push of this repository is under way. */
  busy: boolean;
  /** Create PR. */
  create: () => void;
  /** An item of its menu (`prMenu`'s values). */
  menu: (value: string) => void;
}

/**
 * A repository's split button (sketch 3r / 3t `.rsplit`): Open PR #n, else
 * Create PR, joined to the menu of the other ways to share its branch. The
 * panel's Changes rows and the editor's commit bar draw the same one; the
 * host styles it with {@link shareStyles}.
 */
export function shareControl(r: RepoChanges, a: ShareActions) {
  const off = prOff(r);
  const main = r.pr
    ? html`<nsb-button size="sm" class="join" title="Open pull request #${r.pr.number} on GitHub" @click=${() => r.pr && void openUrl(r.pr.url)}>Open PR #${r.pr.number}</nsb-button>`
    : html`<nsb-button size="sm" class="join" ?disabled=${off !== null} ?loading=${a.busy} title=${off ?? "Push the branch and open a pull request"} @click=${a.create}>Create PR</nsb-button>`;
  return html`<span class="share">
    ${main}
    <nsb-menu label="More ways to share ${r.branch}" align="end" .items=${prMenu(r)} @select=${(e: CustomEvent<{ value: string }>) => a.menu(e.detail.value)}>
      <nsb-icon-button slot="trigger" size="sm" class="join" label="More ways to share this branch" tip="More" title="More ways to share this branch">${barIcon("chev")}</nsb-icon-button>
    </nsb-menu>
  </span>`;
}

/** One split button, as the sketch: the action and its menu joined. */
export const shareStyles = css`
  .share {
    flex: none;
    display: inline-flex;
    align-items: center;
    margin-left: 8px;
  }
  .share nsb-button.join::part(control) {
    border-top-right-radius: 0;
    border-bottom-right-radius: 0;
  }
  .share nsb-icon-button.join::part(control) {
    border: 1px solid var(--border);
    border-left: 0;
    border-radius: 0 var(--radius-sm) var(--radius-sm) 0;
  }
`;
