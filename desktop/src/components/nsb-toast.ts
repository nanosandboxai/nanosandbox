import { LitElement, css, html } from "lit";
import { boxSizing } from "../styles/shared";

export interface ToastAction {
  label: string;
  run: () => void;
}

/** A small corner notification with a title, a body line and action buttons. */
export class NsbToast extends LitElement {
  static properties = {
    heading: {},
    body: {},
    actions: { attribute: false }
  };

  heading = "";
  body = "";
  actions: ToastAction[] = [];

  static styles = css`
    ${boxSizing}
    :host {
      position: absolute;
      right: 14px;
      bottom: 14px;
      width: 320px;
      max-width: calc(100% - 28px);
      background: var(--bg-elevated);
      border: 1px solid var(--border);
      border-left: 3px solid var(--accent-2);
      border-radius: 8px;
      padding: 10px 12px;
      font-size: 12px;
      box-shadow: 0 12px 30px rgba(0, 0, 0, 0.5);
      z-index: 5;
    }
    b {
      display: block;
      margin-bottom: 3px;
    }
    .body {
      color: var(--text-muted);
      font: 11px var(--mono);
      word-break: break-all;
      max-height: 3.6em;
      overflow: hidden;
    }
    .a {
      display: flex;
      gap: 8px;
      margin-top: 8px;
    }
    button {
      border: 1px solid var(--border);
      background: transparent;
      color: var(--text);
      border-radius: 6px;
      padding: 4px 10px;
      font: 500 12px var(--sans);
      cursor: pointer;
    }
    button:first-child {
      background: var(--accent);
      border-color: var(--accent);
      color: #1a0a0c;
    }
  `;

  render() {
    return html`<div role="status">
      <b>${this.heading}</b>
      <div class="body">${this.body}</div>
      <div class="a">
        ${this.actions.map((a) => html`<button @click=${a.run}>${a.label}</button>`)}
        <button aria-label="Dismiss" @click=${() => this.dispatchEvent(new CustomEvent("nsb-dismiss"))}>Dismiss</button>
      </div>
    </div>`;
  }
}

customElements.define("nsb-toast", NsbToast);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-toast": NsbToast;
  }
}
