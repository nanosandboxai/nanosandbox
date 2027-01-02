import { LitElement, css, html, nothing } from "lit";
import { errorText } from "../errors";
import type { AddOnLink } from "../ipc/bindings/AddOnLink";
import { addonChoose, addonForm } from "../ipc/client";
import { repositoryName } from "../projects";
import { boxSizing } from "../styles/shared";
import "@nanosandbox/ui/button";

/**
 * After `place` refused a project: which of its repositories, `addresses`, it can't read, each
 * with a button that opens the place's page where the person gives access. Nothing when it can
 * read all of them.
 */
export class NsbGiveAccess extends LitElement {
  static properties = {
    place: {},
    addresses: { attribute: false },
    closed: { state: true },
    error: { state: true }
  };

  place = "";
  addresses: readonly string[] = [];
  /** Those that it can't read. */
  closed: { address: string; give: AddOnLink }[] = [];
  error = "";

  static styles = css`
    ${boxSizing}
    :host {
      display: block;
    }
    p {
      display: flex;
      align-items: center;
      justify-content: space-between;
      gap: 8px;
      margin: 8px 0;
      color: var(--text);
      font-size: var(--fs-sm);
    }
  `;

  protected firstUpdated(): void {
    void this.look();
  }

  private async look(): Promise<void> {
    if (this.addresses.length === 0) return;
    const repositories = this.addresses.map((address) => ({ address, ticked: true, branch: null }));
    try {
      const form = await addonForm({ place: this.place, agent: "", project: null, place_project: null, repositories, home_volume: null, again: true, values: {}, picks: {}, extras: [] });
      this.closed = form.repositories.flatMap(({ address, give }) => (give ? [{ address, give }] : []));
    } catch {
      // The refusal above says what is wrong.
    }
  }

  private async open(give: AddOnLink): Promise<void> {
    this.error = "";
    try {
      await addonChoose(give.item);
    } catch (err) {
      this.error = errorText(err);
    }
  }

  render() {
    return html`${this.closed.map(({ address, give }) => {
      const name = repositoryName(address);
      return html`<p>${name}<nsb-button size="sm" label="Give login for ${name}" @click=${() => void this.open(give)}>Give login</nsb-button></p>`;
    })}
    ${this.error === "" ? nothing : html`<p role="alert">${this.error}</p>`}`;
  }
}

customElements.define("nsb-give-access", NsbGiveAccess);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-give-access": NsbGiveAccess;
  }
}
