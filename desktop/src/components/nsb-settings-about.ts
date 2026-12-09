import { LitElement, css, html, nothing } from "lit";
import { openUrl } from "@tauri-apps/plugin-opener";
import { boxSizing } from "../styles/shared";
import { toApiError } from "../ipc/client";
import type { SettingsSnapshot } from "../ipc/bindings/SettingsSnapshot";
import { findRow } from "./settings-row";
import { settingsStyles } from "./settings.styles";
import logoUrl from "../assets/logo.svg";

/** Settings → About: logo, versions, licence and links (opened in the browser). */
export class NsbSettingsAbout extends LitElement {
  static properties = {
    query: {},
    snap: { attribute: false },
    note: { state: true }
  };

  query = "";
  snap: SettingsSnapshot | null = null;
  note: string | null = null;

  static styles = [
    boxSizing,
    settingsStyles,
    css`
      .brand {
        display: flex;
        gap: 14px;
        align-items: center;
      }
      .brand .name {
        font-size: 15px;
        font-weight: 600;
      }
      .brand .muted {
        font-size: 12px;
      }
    `
  ];

  private async open(url: string): Promise<void> {
    try {
      await openUrl(url);
      this.note = null;
    } catch (err) {
      this.note = `Could not open ${url}: ${toApiError(err).message}`;
    }
  }

  private link(url: string) {
    return html`<a href=${url} @click=${(e: Event) => {
      e.preventDefault();
      void this.open(url);
    }}>${url.replace(/^https:\/\//, "")}</a>`;
  }

  render() {
    const s = this.snap;
    const q = this.query;
    const rt = s?.runtime ?? null;
    return html`<nsb-section heading="About" sub="Nanosandbox runs AI coding agents in hardware-isolated microVMs.">
      <nsb-card role="region" aria-label="Nanosandbox">
        <div class="brand">
          <img class="logo" src=${logoUrl} alt="Nanosandbox" width="48" height="48" />
          <div><div class="name">Nanosandbox</div><div class="muted">${s ? `Version ${s.app_version}` : ""}</div></div>
        </div>
      </nsb-card>
      ${s
        ? html`<nsb-card role="region" aria-label="About">
            ${findRow("about", "App version", q, html`<span>${s.app_version}</span>`)}
            ${findRow("about", "Runtime version", q, html`<span>${rt ? `${rt.runtime_version} · protocol ${rt.protocol_version}` : `— (${s.runtime_error?.message ?? "no runtime"})`}</span>`)}
            ${findRow("about", "Licence", q, html`<span>${s.license}</span>`)}
            ${findRow("about", "Repository", q, this.link(s.repository))}
            ${findRow("about", "Docs", q, this.link(s.docs))}
          </nsb-card>`
        : nothing}
      ${this.note ? html`<div class="notice" role="alert">${this.note}</div>` : nothing}
    </nsb-section>`;
  }
}

customElements.define("nsb-settings-about", NsbSettingsAbout);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-settings-about": NsbSettingsAbout;
  }
}
