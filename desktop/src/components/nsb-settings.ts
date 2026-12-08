import { LitElement, css, html, nothing } from "lit";
import { openUrl } from "@tauri-apps/plugin-opener";
import { boxSizing } from "../styles/shared";
import { settingsReveal, settingsSnapshot, toApiError } from "../ipc/client";
import type { RuntimeSource } from "../ipc/bindings/RuntimeSource";
import type { SettingsPath } from "../ipc/bindings/SettingsPath";
import type { SettingsSnapshot } from "../ipc/bindings/SettingsSnapshot";
import { THEMES, storedTheme, themeSet, type Theme } from "../theme";
import { keymap } from "../keymap";
import { outdatedMessage } from "../format";
import { drawerStyles } from "./drawer.styles";
import logoUrl from "../assets/logo.svg";

/** How the Settings page names where the helper came from. */
export const SOURCE_LABEL: Record<RuntimeSource, string> = {
  Running: "Running (already started, shared)",
  SpawnedBundled: "Started by the app (bundled)",
  SpawnedInstalled: "Started by the app (installed)"
};

const THEME_LABEL: Record<Theme, string> = { dark: "Dark", light: "Light", system: "System" };

interface PathRow {
  label: string;
  path: string;
  reveal: SettingsPath;
  detail?: string;
}

/** The Paths section's rows. */
export function pathRows(s: SettingsSnapshot): PathRow[] {
  return [
    { label: "NANOSB_HOME", path: s.nanosb_home, reveal: "NanosbHome" },
    { label: "Desktop data", path: s.desktop_dir, reveal: "DesktopData", detail: "workspace.json, recent.json" },
    { label: "Sandbox logs", path: s.logs_dir, reveal: "Logs", detail: "<sandbox>/logs/" }
  ];
}

/**
 * Settings page (gear): Appearance (theme), Runtime (read-only — the helper
 * is shared, so there is no restart), Paths (reveal / copy), Keyboard
 * (platform modifier) and About.
 */
export class NsbSettings extends LitElement {
  static properties = {
    snap: { state: true },
    error: { state: true },
    note: { state: true },
    theme: { state: true }
  };

  snap: SettingsSnapshot | null = null;
  error: string | null = null;
  /** The last copy/reveal outcome. */
  note: string | null = null;
  theme: Theme = storedTheme();

  static styles = css`
    ${boxSizing}
    ${drawerStyles}
    :host {
      display: block;
      flex: 1;
      min-height: 0;
      min-width: 0;
      align-self: stretch;
      justify-self: stretch;
      overflow: auto;
    }
    .pagehead {
      display: flex;
      align-items: center;
      gap: 10px;
      padding: 14px 16px 10px;
    }
    h2 {
      margin: 0;
      font-size: 16px;
      font-weight: 600;
    }
    .sub {
      color: var(--text-muted);
      font-size: 12px;
    }
    .cards {
      display: grid;
      grid-template-columns: repeat(auto-fit, minmax(420px, 1fr));
      gap: 10px;
      padding: 0 16px 16px;
    }
    .card {
      border: 1px solid var(--border);
      border-radius: 8px;
      padding: 12px;
      background: var(--bg-elevated);
      min-width: 0;
    }
    .card.wide {
      grid-column: 1 / -1;
    }
    .about {
      display: flex;
      align-items: flex-start;
      gap: 12px;
    }
    .about .logo {
      flex: none;
      width: 48px;
      height: 48px;
      margin: -4px 0 0 -4px;
    }
    .seg {
      display: inline-flex;
      border: 1px solid var(--border);
      border-radius: 6px;
      overflow: hidden;
    }
    .seg button {
      border: 0;
      background: transparent;
      padding: 4px 12px;
      font: 12px var(--sans);
      color: var(--text-muted);
      cursor: pointer;
    }
    .seg button.on {
      background: var(--bg-app);
      color: var(--text);
    }
    .kv {
      gap: 6px 14px;
      align-items: baseline;
    }
    .caps {
      display: flex;
      flex-wrap: wrap;
      gap: 4px;
    }
    /* Not .kv's muted odd cells: these spans sit inside a value cell. */
    .kv .caps .cap {
      color: var(--text-subtle);
    }
    .cap {
      font: 11px var(--mono);
      padding: 0 6px;
      border: 1px solid var(--border);
      border-radius: 4px;
      color: var(--text-subtle);
    }
    .path {
      display: grid;
      grid-template-columns: 110px 1fr auto;
      gap: 4px 10px;
      align-items: center;
      font-size: 12px;
      padding: 4px 0;
    }
    .path .l {
      color: var(--text-muted);
    }
    .path .p {
      min-width: 0;
      overflow-wrap: anywhere;
    }
    .path .d {
      display: block;
      color: var(--text-muted);
      font-size: 11px;
    }
    .rowact {
      gap: 10px;
    }
    .hint {
      margin: 8px 0 0;
      font-size: 11.5px;
      color: var(--text-muted);
    }
    td.keys {
      font: 12px var(--mono);
      color: var(--text);
      width: 40%;
    }
    td {
      padding: 6px 4px;
    }
    a {
      color: var(--accent);
      text-decoration: none;
      cursor: pointer;
    }
    .notice,
    .note {
      margin: 0 16px 10px;
    }
  `;

  connectedCallback(): void {
    super.connectedCallback();
    void this.load();
  }

  async load(): Promise<void> {
    try {
      this.snap = await settingsSnapshot();
      this.error = null;
    } catch (err) {
      this.error = toApiError(err).message;
    }
  }

  private pickTheme(t: Theme): void {
    themeSet(t);
    this.theme = t;
  }

  private async reveal(which: SettingsPath): Promise<void> {
    try {
      await settingsReveal(which);
      this.note = null;
    } catch (err) {
      this.note = toApiError(err).message;
    }
  }

  private async copy(path: string): Promise<void> {
    try {
      await navigator.clipboard.writeText(path);
      this.note = `Copied ${path}`;
    } catch (err) {
      this.note = `Copy failed: ${toApiError(err).message}`;
    }
  }

  private async open(url: string): Promise<void> {
    try {
      await openUrl(url);
    } catch (err) {
      this.note = `Could not open ${url}: ${toApiError(err).message}`;
    }
  }

  private renderRuntime(s: SettingsSnapshot) {
    const rt = s.runtime;
    if (!rt) return html`<div class="notice" role="alert">No runtime: ${s.runtime_error?.message ?? "unknown"}</div>`;
    return html`${rt.outdated ? html`<div class="notice" role="alert">${outdatedMessage(rt.runtime_version, rt.app_version)}</div>` : nothing}
      <div class="kv">
        <span>Runtime</span><span>${rt.runtime_version}</span>
        <span>Protocol</span><span>${rt.protocol_version}${rt.compatible ? "" : " (incompatible)"}</span>
        <span>Source</span><span>${SOURCE_LABEL[rt.source]}</span>
        <span>Helper socket</span><span class="mono">${rt.helper_socket}</span>
        <span>Executable</span><span class="mono">${rt.runtime_exe ?? "—"}</span>
        <span>Capabilities</span><span class="caps">${rt.capabilities.map((c) => html`<span class="cap">${c}</span>`)}</span>
      </div>
      <p class="hint">One helper serves every Nanosandbox front end on this NANOSB_HOME (CLI, TUI, SDKs, this app), so the app never restarts or stops it.</p>`;
  }

  private renderPaths(s: SettingsSnapshot) {
    return pathRows(s).map(
      (r) => html`<div class="path">
        <span class="l">${r.label}</span>
        <span class="p"><span class="mono">${r.path}</span>${r.detail ? html`<span class="d">${r.detail}</span>` : nothing}</span>
        <span class="rowact">
          <button aria-label="Reveal ${r.label}" @click=${() => void this.reveal(r.reveal)}>Reveal</button>
          <button aria-label="Copy ${r.label} path" @click=${() => void this.copy(r.path)}>Copy</button>
        </span>
      </div>`
    );
  }

  render() {
    const s = this.snap;
    return html`
      <div class="pagehead"><h2>Settings</h2><span class="sub">${s ? `Nanosandbox ${s.app_version}` : ""}</span></div>
      ${this.error ? html`<div class="notice" role="alert">${this.error}</div>` : nothing}
      ${this.note ? html`<div class="note" role="status">${this.note}</div>` : nothing}
      <div class="cards">
        <section class="card" aria-label="Appearance">
          <h4>Appearance</h4>
          <div class="seg" role="group" aria-label="Theme">
            ${THEMES.map(
              (t) => html`<button class=${t === this.theme ? "on" : ""} aria-pressed=${t === this.theme ? "true" : "false"} @click=${() => this.pickTheme(t)}>
                ${THEME_LABEL[t]}
              </button>`
            )}
          </div>
          <p class="hint">Also <span class="mono">/theme dark|light|system</span> in the Workspace.</p>
        </section>
        <section class="card" aria-label="About">
          <h4>About</h4>
          <div class="about">
            <img class="logo" src=${logoUrl} alt="Nanosandbox" width="48" height="48" />
            ${s
              ? html`<div class="kv">
                  <span>Version</span><span>${s.app_version}</span>
                  <span>Licence</span><span>${s.license}</span>
                  <span>Source</span><span><a @click=${() => void this.open(s.repository)}>${s.repository.replace(/^https:\/\//, "")}</a></span>
                  <span>Docs</span><span><a @click=${() => void this.open(s.docs)}>${s.docs.replace(/^https:\/\//, "")}</a></span>
                </div>`
              : nothing}
          </div>
        </section>
        <section class="card wide" aria-label="Runtime"><h4>Runtime</h4>${s ? this.renderRuntime(s) : nothing}</section>
        <section class="card wide" aria-label="Paths"><h4>Paths</h4>${s ? this.renderPaths(s) : nothing}</section>
        <section class="card wide" aria-label="Keyboard">
          <h4>Keyboard</h4>
          <table>
            <tbody>
              ${keymap().map((k) => html`<tr><td class="keys">${k.keys}</td><td>${k.action}</td></tr>`)}
            </tbody>
          </table>
        </section>
      </div>
    `;
  }
}

customElements.define("nsb-settings", NsbSettings);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-settings": NsbSettings;
  }
}
