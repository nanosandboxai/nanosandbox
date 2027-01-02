import { LitElement, css, html, nothing } from "lit";
import { openUrl } from "@tauri-apps/plugin-opener";
import type { AddOnChangedFile } from "../ipc/bindings/AddOnChangedFile";
import type { AddOnRepository } from "../ipc/bindings/AddOnRepository";
import { counts, statusName, totals } from "../changed-files";
import { shortPath } from "../path-parts";
import type { PlaceChange } from "../places";
import { changesStyles } from "./changes.styles";
import { barIcon } from "./icons";
import { wsDrawerStyles } from "./ws-drawer.styles";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/chip";
import "@nanosandbox/ui/icon-button";

const LETTER = { added: "A", changed: "M", deleted: "D" } as const;

/** What is done with a repository's work: its pull request is opened, or one is made (or gets the new commits). */
export function prButtons(r: AddOnRepository, make: (() => void) | null) {
  const pr = r.pull_request;
  if (!pr && !make) return nothing;
  return html`<span class="share">
    ${pr ? html`<nsb-button size="sm" title=${`Open ${pr.url}`} @click=${() => void openUrl(pr.url)}>Open PR #${pr.number}</nsb-button>` : nothing}
    ${make ? html`<nsb-button size="sm" title=${pr ? "Push the new commits to the pull request" : "Push to a new branch and open a pull request"} @click=${make}>${pr ? "Push more" : "Create PR"}</nsb-button>` : nothing}
  </span>`;
}

/** "3 files", or "500+ files" when there are more than were sent. */
export function filesCount(r: AddOnRepository): string {
  return `${r.files.length}${r.more ? "+" : ""} ${r.files.length === 1 && !r.more ? "file" : "files"}`;
}

/** `+N` and `−M` of all files of a repository. */
export function repositoryTotals(r: AddOnRepository): { add: string | null; del: string | null } {
  const sum = (of: "added" | "removed") => r.files.reduce((n, f) => n + (f[of] ?? 0), 0);
  return totals(sum("added"), sum("removed"));
}

/**
 * The Changes screen in the panel of a sandbox in one of the add-on's places,
 * as `nsb-branch-changes` is for this computer's: each repository with its
 * branch and its changed files. The panel (`nsb-place-panel`) reads them. A
 * click on a file asks for its diff beside the panel, a second one closes it
 * (`nsb-change`, PlaceChange or null). Fires `nsb-refresh` and `nsb-back`
 * (also Esc, once no diff is open).
 */
export class NsbPlaceChanges extends LitElement {
  static properties = {
    repositories: { attribute: false },
    repository: { attribute: false },
    note: { attribute: false },
    can: { type: Boolean },
    canPr: { type: Boolean },
    open: { attribute: false },
    active: { type: Boolean }
  };

  /** Null until they are read. */
  repositories: readonly AddOnRepository[] | null = null;
  /** Only this one, or null: all of them. */
  repository: string | null = null;
  /** Above the list: why it could not be read, or that it is being read. */
  note: unknown = null;
  /** They can be read again, and a file's diff can be shown. */
  can = true;
  /** A pull request can be made of them (`nsb-create-pr`, the repository's path). */
  canPr = false;
  /** The file whose diff shows beside the panel: its row is marked. */
  open: PlaceChange | null = null;
  /** It is on screen with nothing over it: Esc is its own. */
  active = true;

  static styles = [
    wsDrawerStyles,
    changesStyles,
    css`
      :host {
        border: 0;
        border-radius: 0;
      }
      .sum {
        padding: 6px 0 0;
      }
      .sum .mono {
        color: var(--text);
        overflow-wrap: anywhere;
      }
      .share {
        display: inline-flex;
        gap: 6px;
        margin-left: auto;
      }
      section + section {
        padding-top: 8px;
        border-top: 1px solid var(--border-subtle);
      }
      button.file:disabled {
        cursor: default;
      }
    `
  ];

  private readonly onKey = (e: KeyboardEvent) => {
    if (e.key !== "Escape" || e.defaultPrevented || !this.active) return;
    if (this.open) this.show(null);
    else this.fire("nsb-back");
  };

  connectedCallback(): void {
    super.connectedCallback();
    window.addEventListener("keydown", this.onKey);
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    window.removeEventListener("keydown", this.onKey);
  }

  /** The keyboard goes to a file's row (its diff was closed). */
  focusFile(at: PlaceChange): void {
    const rows = this.renderRoot.querySelectorAll<HTMLButtonElement>("button.file");
    [...rows].find((b) => b.dataset.repository === at.repository && b.dataset.path === at.file)?.focus();
  }

  private fire(name: string): void {
    this.dispatchEvent(new CustomEvent(name));
  }

  private show(change: PlaceChange | null): void {
    this.dispatchEvent(new CustomEvent<PlaceChange | null>("nsb-change", { detail: change }));
  }

  private renderFile(repository: string, f: AddOnChangedFile) {
    const status = LETTER[f.status];
    const { add, del } = counts({ status, added: f.added, removed: f.removed });
    const on = this.open?.repository === repository && this.open.file === f.path;
    return html`<div class="row ${on ? "on" : ""}">
      <button class="file ${on ? "on" : ""}" aria-pressed=${on ? "true" : "false"} data-repository=${repository} data-path=${f.path} ?disabled=${!this.can} @click=${() => this.show(on ? null : { repository, file: f.path })}>
        <span class="st ${status}" title=${statusName(status)} aria-label=${statusName(status)}>${status}</span>
        ${shortPath(f.path)}
        ${add || del ? html`<span class="delta">${add ? html`<span class="add">${add}</span>` : nothing}${add && del ? " " : ""}${del ? html`<span class="del">${del}</span>` : nothing}</span>` : nothing}
      </button>
    </div>`;
  }

  private renderRepository(r: AddOnRepository) {
    const { add, del } = repositoryTotals(r);
    return html`<section aria-label=${r.path}>
      <div class="sum">
        <div class="l"><span class="mono">${r.path}</span>${r.branch ? html`<nsb-chip tone="info" title=${r.branch}>⎇ ${r.branch}</nsb-chip>` : nothing}${r.files.length > 0 ? prButtons(r, this.canPr ? () => this.dispatchEvent(new CustomEvent<string>("nsb-create-pr", { detail: r.path })) : null) : nothing}</div>
        ${r.files.length > 0
          ? html`<div class="l"><span>${filesCount(r)}</span><span class="tot">${add ? html`<span class="add">${add}</span>` : nothing} ${del ? html`<span class="del">${del}</span>` : nothing}</span></div>`
          : nothing}
      </div>
      ${r.files.length > 0 ? html`<div class="list">${r.files.map((f) => this.renderFile(r.path, f))}</div>` : html`<p class="note">No changes.</p>`}
      ${r.more ? html`<p class="note">There are more than are shown here.</p>` : nothing}
    </section>`;
  }

  render() {
    const shown = this.repositories?.filter((r) => this.repository === null || r.path === this.repository);
    return html`<div class="head">
        <nsb-icon-button label="Back to the sandbox panel" tip="Back" @click=${() => this.fire("nsb-back")}>${barIcon("back")}</nsb-icon-button>
        <h3>Changes</h3>
        <nsb-icon-button label="Refresh changes" tip="Refresh" ?disabled=${!this.can} @click=${() => this.fire("nsb-refresh")}>${barIcon("refresh")}</nsb-icon-button>
      </div>
      <div class="body">
        ${this.note ?? nothing}
        ${shown === undefined ? nothing : shown.length > 0 ? shown.map((r) => this.renderRepository(r)) : html`<p class="note">There is no Git repository in it.</p>`}
      </div>`;
  }
}

customElements.define("nsb-place-changes", NsbPlaceChanges);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-place-changes": NsbPlaceChanges;
  }
}
