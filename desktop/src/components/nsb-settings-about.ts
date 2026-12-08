import { LitElement, css, html, nothing } from "lit";
import { openUrl } from "@tauri-apps/plugin-opener";
import { boxSizing } from "../styles/shared";
import { toApiError } from "../ipc/client";
import type { SettingsSnapshot } from "../ipc/bindings/SettingsSnapshot";
import { settingRow } from "./settings-row";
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
    return html`<div><h2 class="h2">About</h2><div class="sub">Nanosandbox runs AI coding agents in hardware-isolated microVMs.</div></div>
      <section class="card brand" aria-label="Nanosandbox">
        <img class="logo" src=${logoUrl} alt="Nanosandbox" width="48" height="48" />
        <div><div class="name">Nanosandbox</div><div class="sub">${s ? `Version ${s.app_version}` : ""}</div></div>
      </section>
      ${s
        ? html`<section class="card" aria-label="About">
            ${settingRow("about", "App version", q, s.app_version)}
            ${settingRow("about", "Runtime version", q, rt ? `${rt.runtime_version} · protocol ${rt.protocol_version}` : `— (${s.runtime_error?.message ?? "no runtime"})`)}
            ${settingRow("about", "Licence", q, s.license)}
            ${settingRow("about", "Repository", q, this.link(s.repository))}
            ${settingRow("about", "Docs", q, this.link(s.docs))}
          </section>`
        : nothing}
      ${this.note ? html`<div class="notice" role="alert">${this.note}</div>` : nothing}`;
  }
}

customElements.define("nsb-settings-about", NsbSettingsAbout);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-settings-about": NsbSettingsAbout;
  }
}
