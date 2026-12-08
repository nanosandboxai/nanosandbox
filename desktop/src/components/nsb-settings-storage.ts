import { LitElement, html, nothing } from "lit";
import { boxSizing } from "../styles/shared";
import { settingsReveal, toApiError } from "../ipc/client";
import type { RuntimeSource } from "../ipc/bindings/RuntimeSource";
import type { SettingsPath } from "../ipc/bindings/SettingsPath";
import type { SettingsSnapshot } from "../ipc/bindings/SettingsSnapshot";
import { outdatedMessage } from "../format";
import { cardTitle, settingRow } from "./settings-row";
import { settingsStyles } from "./settings.styles";

/** How the Settings page names where the helper came from. */
export const SOURCE_LABEL: Record<RuntimeSource, string> = {
  Running: "Running (already started, shared)",
  SpawnedBundled: "Started by the app (bundled)",
  SpawnedInstalled: "Started by the app (installed)"
};

interface PathRow {
  label: string;
  path: string;
  reveal: SettingsPath;
  detail?: string;
}

/** The data-location rows. */
export function pathRows(s: SettingsSnapshot): PathRow[] {
  return [
    { label: "NANOSB_HOME", path: s.nanosb_home, reveal: "NanosbHome" },
    { label: "Desktop data", path: s.desktop_dir, reveal: "DesktopData", detail: "workspace.json, recent.json, settings.json" },
    { label: "Sandbox logs", path: s.logs_dir, reveal: "Logs", detail: "<sandbox>/logs/" }
  ];
}

/**
 * Settings → Runtime & storage: the shared helper (read-only: it serves every
 * front end on this NANOSB_HOME, so the app never restarts or stops it) and
 * where Nanosandbox keeps its files (Reveal · Copy).
 */
export class NsbSettingsStorage extends LitElement {
  static properties = {
    query: {},
    snap: { attribute: false },
    note: { state: true }
  };

  query = "";
  snap: SettingsSnapshot | null = null;
  /** The last copy/reveal outcome. */
  note: string | null = null;

  static styles = [boxSizing, settingsStyles];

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

  private renderRuntime(s: SettingsSnapshot) {
    const q = this.query;
    const rt = s.runtime;
    if (!rt) return html`<div class="notice" role="alert">No runtime: ${s.runtime_error?.message ?? "unknown"}</div>`;
    return html`${rt.outdated ? html`<div class="warnbox" role="alert">${outdatedMessage(rt.runtime_version, rt.app_version)}</div>` : nothing}
      ${settingRow("storage", "Version", q, html`${rt.runtime_version} · protocol ${rt.protocol_version}${rt.compatible ? "" : html` <span class="chip e">incompatible</span>`}`)}
      ${settingRow("storage", "Source", q, SOURCE_LABEL[rt.source])}
      ${settingRow("storage", "Helper socket", q, html`<span class="mono">${rt.helper_socket}</span>`)}
      ${settingRow("storage", "Capabilities", q, html`${rt.capabilities.map((c) => html`<span class="chip">${c}</span>`)}`)}`;
  }

  private renderPaths(s: SettingsSnapshot) {
    return pathRows(s).map((r) =>
      settingRow(
        "storage",
        r.label,
        this.query,
        html`<span class="mono">${r.path}</span>
          <button class="btn sm ghost" aria-label="Reveal ${r.label}" @click=${() => void this.reveal(r.reveal)}>Reveal</button>
          <button class="btn sm ghost" aria-label="Copy ${r.label} path" @click=${() => void this.copy(r.path)}>Copy</button>`,
        { help: r.detail }
      )
    );
  }

  render() {
    const s = this.snap;
    const q = this.query;
    return html`<div><h2 class="h2">Runtime &amp; storage</h2><div class="sub">The shared runtime helper and what Nanosandbox keeps on disk.</div></div>
      ${this.note ? html`<div class="note" role="status">${this.note}</div>` : nothing}
      <section class="card" aria-label="Runtime">
        ${cardTitle("storage", "Runtime", q)}
        <p class="hint">One helper serves every Nanosandbox front end on this NANOSB_HOME (CLI, TUI, SDKs, this app), so the app never restarts or stops it.</p>
        ${s ? this.renderRuntime(s) : nothing}
      </section>
      <section class="card" aria-label="Data location">
        ${cardTitle("storage", "Data location", q)}
        <p class="hint">Where Nanosandbox and this app keep their files.</p>
        ${s ? this.renderPaths(s) : nothing}
      </section>`;
  }
}

customElements.define("nsb-settings-storage", NsbSettingsStorage);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-settings-storage": NsbSettingsStorage;
  }
}
