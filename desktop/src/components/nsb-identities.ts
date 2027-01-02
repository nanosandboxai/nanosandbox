import { LitElement, css, html, nothing } from "lit";
import { repeat } from "lit/directives/repeat.js";
import { count } from "../bulk";
import { errorText, notifyError } from "../errors";
import { ago } from "../format";
import type { AddOnPlace } from "../ipc/bindings/AddOnPlace";
import type { PlaceIdentity } from "../ipc/bindings/PlaceIdentity";
import { placeIdentities, placeIdentityOff, placeIdentityPage } from "../ipc/place-identities";
import { notify } from "../notices";
import { boxSizing, pageStyles } from "../styles/shared";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/icon-button";
import { failedTitle, renderConfirmDialog, type Confirm } from "./confirm-dialog";
import { drawerStyles } from "./drawer.styles";
import { barIcon, barIconStyles } from "./icons";
import "./nsb-agent-icon";
import { Pager, pagerStyles } from "./pager";

/** The identities of one place: what each can do, and Turn off. The place makes and changes them on its own page. */
export class NsbPlaceIdentities extends LitElement {
  static properties = {
    place: { attribute: false },
    all: { state: true },
    error: { state: true },
    confirm: { state: true }
  };

  place!: AddOnPlace;
  /** `null`: not read yet. */
  all: PlaceIdentity[] | null = null;
  error: string | null = null;
  confirm: Confirm | null = null;

  /** Where `all` is from; an answer for something else is dropped. */
  private of = "";
  private readonly pages = new Pager(this, "place-identities");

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
  `;

  connectedCallback(): void {
    super.connectedCallback();
    window.addEventListener("focus", this.onFocus);
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    window.removeEventListener("focus", this.onFocus);
  }

  /** The person may have changed one in the browser. */
  private readonly onFocus = () => {
    if (this.all !== null) void this.load();
  };

  protected willUpdate(): void {
    const of = `${this.place.id}/${this.place.off === null}`;
    if (of === this.of) return;
    this.of = of;
    this.all = null;
    this.error = null;
    this.confirm = null;
    if (this.place.off === null) void this.load();
  }

  async load(): Promise<void> {
    const of = this.of;
    try {
      const all = await placeIdentities(this.place.id);
      if (of !== this.of) return;
      this.all = all;
      this.error = null;
    } catch (err) {
      if (of === this.of) this.error = errorText(err);
    }
  }

  private async openPage(): Promise<void> {
    try {
      await placeIdentityPage(this.place.id);
    } catch (err) {
      notifyError("Could not open the page of the identities", err, { source: "addon" });
    }
  }

  private requestOff(i: PlaceIdentity): void {
    this.confirm = {
      title: `Turn off ${i.name}?`,
      body: `Its access to ${this.place.name} ends at once, in every sandbox and program that uses it. You can turn it on again on the web.`,
      label: "Turn off",
      run: async () => {
        await placeIdentityOff(this.place.id, i.id);
        notify({ tone: "success", title: `${i.name} is off in ${this.place.name}`, source: "addon" });
      }
    };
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

  private renderManage(filled: boolean) {
    return html`<nsb-button variant=${filled ? "filled" : "outline"} title="Make and change identities in your browser" @click=${() => void this.openPage()}>Manage on web</nsb-button>`;
  }

  private renderTable(all: PlaceIdentity[]) {
    const now = Date.now();
    return html`<table aria-label="Identities in ${this.place.name}">
      <colgroup><col style="width:24%" /><col style="width:44%" /><col style="width:14%" /><col style="width:10%" /><col style="width:8%" /></colgroup>
      <thead><tr><th>Name</th><th>What it can do</th><th>Last used</th><th>State</th><th></th></tr></thead>
      <tbody>
        ${this.pages.rows(all).map(
          (i) => html`<tr>
            <td class="name" title=${i.name}>${i.name}</td>
            <td class="mono" title=${i.about}>${i.about}</td>
            <td class=${i.used_ms === null ? "muted" : ""}>${(i.used_ms !== null && ago(i.used_ms, now)) || "—"}</td>
            <td class=${i.on ? "" : "muted"}>${i.on ? "On" : "Off"}</td>
            <td>${i.on
              ? html`<span class="rowact"><nsb-icon-button label="Turn off ${i.name}" tip="Turn off" @click=${() => this.requestOff(i)}>${barIcon("stop")}</nsb-icon-button></span>`
              : nothing}</td>
          </tr>`
        )}
      </tbody>
    </table>`;
  }

  private renderBody() {
    if (this.place.off !== null || (this.error !== null && this.all === null)) return nothing;
    if (this.all === null) return html`<div class="blank" role="status"><p>Reading the identities of ${this.place.name}…</p></div>`;
    if (this.all.length > 0) return this.renderTable(this.all);
    return html`<div class="blank"><nsb-agent-icon></nsb-agent-icon>
      <p>No identities in ${this.place.name} yet. With one, the code in a sandbox can use ${this.place.name} without a key.</p>
      <span class="acts">${this.renderManage(true)}</span>
    </div>`;
  }

  render() {
    const n = this.all?.length ?? 0;
    const problem = this.place.off ?? (this.error === null ? null : `Could not read the identities: ${this.error}`);
    return html`
      <div class="pagehead">
        <h2>Identities</h2>
        ${this.all ? html`<span class="sub">${count(n, ["identity", "identities"])} in ${this.place.name}</span>` : nothing}
        <div class="r">${n > 0 ? this.renderManage(false) : nothing}</div>
      </div>
      ${problem === null
        ? nothing
        : html`<div class="notice" role="alert">${problem}${this.place.off === null ? html` <nsb-button size="sm" @click=${() => void this.load()}>Try again</nsb-button>` : nothing}</div>`}
      <section class="panel"><div class="tablewrap">${this.renderBody()}</div>${this.all ? this.pages.render() : nothing}</section>
      ${renderConfirmDialog(this, this.confirm, (ok) => (ok ? void this.confirmed() : (this.confirm = null)))}
    `;
  }
}

/** The page: every place that has identities. This computer has none. */
export class NsbIdentities extends LitElement {
  static properties = { places: { attribute: false } };

  places: AddOnPlace[] = [];

  static styles = css`
    :host {
      display: flex;
      flex-direction: column;
      gap: 24px;
      flex: 1;
      min-width: 0;
      min-height: 0;
      align-self: stretch;
      justify-self: stretch;
    }
  `;

  render() {
    const places = this.places.filter((p) => p.identities);
    if (places.length === 0) return html`<p role="status">There are no identities to show now.</p>`;
    return repeat(places, (p) => p.id, (p) => html`<nsb-place-identities .place=${p}></nsb-place-identities>`);
  }
}

customElements.define("nsb-place-identities", NsbPlaceIdentities);
customElements.define("nsb-identities", NsbIdentities);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-place-identities": NsbPlaceIdentities;
    "nsb-identities": NsbIdentities;
  }
}
