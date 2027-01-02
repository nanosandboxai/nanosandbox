import { LitElement, css, html, nothing } from "lit";
import { count } from "../bulk";
import { errorText, notifyError } from "../errors";
import { placeLibrary, placeLibraryDelete, placeLibrarySignIn, placeLibrarySignOut } from "../ipc/place-library";
import type { AddOnPlace } from "../ipc/bindings/AddOnPlace";
import type { PlaceEntry } from "../ipc/bindings/PlaceEntry";
import type { PlaceKind } from "../ipc/bindings/PlaceKind";
import { notify } from "../notices";
import { copyLabel, givenText, placeDeleteBody, placeSignOutBody, PLACE_KINDS, signInText } from "../place-library";
import { boxSizing, pageStyles } from "../styles/shared";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/icon-button";
import { failedTitle, renderConfirmDialog, type Confirm } from "./confirm-dialog";
import { drawerStyles } from "./drawer.styles";
import { BAR_ICONS, barIcon, barIconStyles } from "./icons";
import "./nsb-agent-icon";
import "./nsb-place-entry-dialog";
import type { NsbPlaceEntryDialog } from "./nsb-place-entry-dialog";
import { Pager, pagerStyles } from "./pager";

/** The entries of one kind in a place of the add-on: add, copy from this computer, edit, delete. */
export class NsbPlaceLibrary extends LitElement {
  static properties = {
    kind: { reflect: true },
    place: { attribute: false },
    entries: { state: true },
    error: { state: true },
    confirm: { state: true }
  };

  kind: PlaceKind = "skills";
  place!: AddOnPlace;
  /** `null`: not read yet. */
  entries: PlaceEntry[] | null = null;
  error: string | null = null;
  confirm: Confirm | null = null;

  /** What `entries` are of; an answer for something else is dropped. */
  private of = "";
  private readonly pages = new Pager(this, "place-library");

  static styles = css`
    ${boxSizing}
    ${drawerStyles}
    ${pageStyles}
    ${pagerStyles}
    ${barIconStyles}
    :host {
      display: flex;
      flex-direction: column;
      flex: 1;
      gap: 14px;
      min-width: 0;
      min-height: 0;
      position: relative;
    }
    .notice {
      margin: 0;
    }
    td:not(:last-child) {
      overflow: hidden;
      text-overflow: ellipsis;
      white-space: nowrap;
    }
    td.name,
    td.mono {
      font: var(--fs-sm) var(--mono);
    }
    td.wait {
      color: var(--text-muted);
    }
    .sign {
      display: flex;
      align-items: center;
      justify-content: space-between;
      gap: 8px;
    }
    .sign.ended > span {
      color: var(--warn);
    }
  `;

  connectedCallback(): void {
    super.connectedCallback();
    window.addEventListener("focus", this.onFocus);
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    window.removeEventListener("focus", this.onFocus);
  }

  /** The person may have signed in to a server in the browser. */
  private readonly onFocus = () => {
    if (this.kind === "mcp" && this.entries !== null) void this.load();
  };

  protected willUpdate(): void {
    const of = `${this.place.id}/${this.kind}/${this.place.off === null}`;
    if (of === this.of) return;
    this.of = of;
    this.entries = null;
    this.error = null;
    this.confirm = null;
    if (this.place.off === null) void this.load();
  }

  async load(): Promise<void> {
    const of = this.of;
    try {
      const entries = await placeLibrary({ place: this.place.id, kind: this.kind });
      if (of !== this.of) return;
      this.entries = entries;
      this.error = null;
    } catch (err) {
      if (of === this.of) this.error = errorText(err);
    }
  }

  private dialog(): NsbPlaceEntryDialog | null {
    return this.renderRoot.querySelector<NsbPlaceEntryDialog>("nsb-place-entry-dialog");
  }

  private requestDelete(e: PlaceEntry): void {
    this.confirm = {
      title: `Delete ${e.name}?`,
      body: placeDeleteBody(this.kind, e, this.place),
      label: "Delete",
      run: async () => {
        await placeLibraryDelete({ place: this.place.id, kind: this.kind }, e.id, e.revision);
        notify({ tone: "success", title: `${e.name} deleted from ${this.place.name}`, source: "addon" });
      }
    };
  }

  private async signIn(e: PlaceEntry): Promise<void> {
    try {
      await placeLibrarySignIn({ place: this.place.id, kind: this.kind }, e.id);
    } catch (err) {
      notifyError(`Could not open the page to sign in to ${e.name}`, err, { source: "addon" });
    }
  }

  private requestSignOut(e: PlaceEntry): void {
    this.confirm = {
      title: `Sign out of ${e.name}?`,
      body: placeSignOutBody(e, this.place),
      label: "Sign out",
      run: async () => {
        await placeLibrarySignOut({ place: this.place.id, kind: this.kind }, e.id);
        notify({ tone: "success", title: `Signed out of ${e.name}`, source: "addon" });
      }
    };
  }

  private renderSignIn(e: PlaceEntry) {
    const text = signInText(e);
    if (text === "") return html`<td class="muted">—</td>`;
    return html`<td title=${text}>
      <span class="sign ${e.sign_in}"
        ><span>${text}</span>${e.sign_in === "in"
          ? html`<nsb-button size="sm" label="Sign out of ${e.name}" @click=${() => this.requestSignOut(e)}>Sign out</nsb-button>`
          : html`<nsb-button size="sm" label="Sign in to ${e.name}" @click=${() => void this.signIn(e)}>Sign in</nsb-button>`}</span
      >
    </td>`;
  }

  private async confirmed(): Promise<void> {
    const c = this.confirm;
    this.confirm = null;
    if (!c) return;
    try {
      await c.run();
    } catch (err) {
      notifyError(failedTitle(c), err, { source: "addon" });
    }
    await this.load();
  }

  private renderActions() {
    const { noun } = PLACE_KINDS[this.kind];
    return html`<nsb-button @click=${() => void this.dialog()?.openCopy()}>${copyLabel()}</nsb-button>
      <nsb-button variant="filled" @click=${() => void this.dialog()?.openEntry(null)}
        ><svg slot="icon" class="i" viewBox="0 0 16 16" aria-hidden="true">${BAR_ICONS.plus}</svg>Add ${noun[0]}</nsb-button
      >`;
  }

  private renderTable(entries: PlaceEntry[]) {
    const { title, columns } = PLACE_KINDS[this.kind];
    // (Each project there can use a registry: nobody is given it.)
    const given = this.kind !== "registries";
    const signs = entries.some((e) => e.sign_in !== null);
    return html`<table aria-label="${title} in ${this.place.name}">
      <colgroup>
        <col style="width:${signs ? 18 : 22}%" />
        ${columns.map(() => html`<col style="width:${(signs ? 24 : 38) / columns.length}%" />`)}
        ${signs ? html`<col style="width:20%" />` : nothing}
        ${given ? html`<col style="width:${signs ? 18 : 20}%" /><col style="width:10%" />` : nothing}
        <col style="width:10%" />
      </colgroup>
      <thead>
        <tr><th>Name</th>${columns.map((c) => html`<th>${c.label}</th>`)}${signs ? html`<th>Sign-in</th>` : nothing}${given ? html`<th>Given to</th><th>Used by</th>` : nothing}<th></th></tr>
      </thead>
      <tbody>
        ${this.pages.rows(entries).map(
          (e) => html`<tr>
            <td class="name" title=${e.name}>${e.name}</td>
            ${columns.map((c) => html`<td class=${c.mono ? "mono" : ""} title=${c.of(e)}>${c.of(e)}</td>`)}
            ${signs ? this.renderSignIn(e) : nothing}
            ${given
              ? html`<td title=${givenText(e, this.place)}>${givenText(e, this.place)}</td>
                  <td class=${e.sandboxes === 0 ? "muted" : ""}>${e.sandboxes === 0 ? "—" : e.sandboxes}</td>`
              : nothing}
            <td>
              <span class="rowact">
                <nsb-icon-button label="Edit ${e.name}" tip="Edit" @click=${() => void this.dialog()?.openEntry(e)}>${barIcon("edit")}</nsb-icon-button>
                <nsb-icon-button label="Delete ${e.name}" tip="Delete" @click=${() => this.requestDelete(e)}>${barIcon("trash")}</nsb-icon-button>
              </span>
            </td>
          </tr>`
        )}
      </tbody>
    </table>`;
  }

  private renderBody() {
    const { noun, empty } = PLACE_KINDS[this.kind];
    if (this.place.off !== null || (this.error !== null && this.entries === null)) return nothing;
    if (this.entries === null) return html`<div class="blank" role="status"><p>Reading the ${noun[1]} of ${this.place.name}…</p></div>`;
    if (this.entries.length > 0) return this.renderTable(this.entries);
    return html`<div class="blank"><nsb-agent-icon></nsb-agent-icon>
      <p>No ${noun[1]} in ${this.place.name} yet. ${empty}</p>
      <span class="acts">${this.renderActions()}</span>
    </div>`;
  }

  render() {
    const { title, noun } = PLACE_KINDS[this.kind];
    const n = this.entries?.length ?? 0;
    const problem = this.place.off ?? (this.error === null ? null : `Could not read the ${noun[1]}: ${this.error}`);
    return html`
      <div class="pagehead">
        <h2>${title}</h2>
        ${this.entries ? html`<span class="sub">${count(n, noun)} in ${this.place.name}</span>` : nothing}
        <div class="r">${n > 0 ? this.renderActions() : nothing}</div>
      </div>
      ${problem === null
        ? nothing
        : html`<div class="notice" role="alert">${problem}${this.place.off === null ? html` <nsb-button size="sm" @click=${() => void this.load()}>Try again</nsb-button>` : nothing}</div>`}
      <section class="panel"><div class="tablewrap">${this.renderBody()}</div>${this.entries ? this.pages.render() : nothing}</section>
      <nsb-place-entry-dialog .kind=${this.kind} .place=${this.place} .entries=${this.entries ?? []} @nsb-place-saved=${() => void this.load()}></nsb-place-entry-dialog>
      ${renderConfirmDialog(this, this.confirm, (ok) => (ok ? void this.confirmed() : (this.confirm = null)))}
    `;
  }
}

customElements.define("nsb-place-library", NsbPlaceLibrary);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-place-library": NsbPlaceLibrary;
  }
}
