import { LitElement, css, html, nothing } from "lit";
import { boxSizing } from "../styles/shared";
import { commandConfirm, commandRun, imageList, settingsReveal, toApiError } from "../ipc/client";
import type { CommandOutcome } from "../ipc/bindings/CommandOutcome";
import type { RuntimeSource } from "../ipc/bindings/RuntimeSource";
import type { SettingsPath } from "../ipc/bindings/SettingsPath";
import type { SettingsSnapshot } from "../ipc/bindings/SettingsSnapshot";
import type { StorageSummary } from "../ipc/bindings/StorageSummary";
import { storageSummary } from "../ipc/settings";
import { bytes, outdatedMessage } from "../format";
import "./nsb-cmd-output";
import type { CmdConfirm, CmdResult } from "./nsb-cmd-output";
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

/** Disk-usage bar colours per `/disk` directory (the sketch's legend). */
export const CATEGORY_COLOR: Record<string, string> = {
  images: "#8b7bff",
  sandboxes: "#ff6b6b",
  clones: "#6ee7b7",
  sessions: "#fcd34d",
  bundles: "#8f8999"
};

/** `sandboxes` → `Sandboxes`. */
function title(label: string): string {
  return label.charAt(0).toUpperCase() + label.slice(1);
}

/** What `/gc` answered, as the Workspace's result panel / confirm show it. */
export function gcOutcome(o: CommandOutcome): { result: CmdResult | null; confirm: CmdConfirm | null } {
  switch (o.kind) {
    case "Table":
      return { result: { kind: "table", title: o.title, columns: o.columns, rows: o.rows, note: o.note }, confirm: null };
    case "Details":
      return { result: { kind: "details", title: o.title, fields: o.fields, body: o.body }, confirm: null };
    case "Confirm":
      return { result: null, confirm: { action: o.action, title: o.title, body: o.body, items: o.items, confirm: o.confirm } };
    case "Message":
      return { result: { kind: "text", text: o.text, error: false }, confirm: null };
    case "Invalid":
      return { result: { kind: "text", text: o.message, error: true }, confirm: null };
    case "Unsupported":
      return { result: { kind: "text", text: `Not available: ${o.reason}`, error: true }, confirm: null };
    default:
      return { result: { kind: "text", text: `Unexpected answer: ${o.kind}`, error: true }, confirm: null };
  }
}

/**
 * Settings → Runtime & storage: the shared helper (read-only: it serves every
 * front end on this NANOSB_HOME, so the app never restarts or stops it) and
 * where Nanosandbox keeps its files (Reveal · Copy), disk usage by
 * directory (`/disk`), the image cache (with the `images` capability), and
 * cleanup: Preview = `/gc --dry-run`, Clean up… = `/gc` with its confirm
 * (stopped sandboxes this app created only — no other destructive path).
 */
export class NsbSettingsStorage extends LitElement {
  static properties = {
    query: {},
    snap: { attribute: false },
    note: { state: true },
    usage: { state: true },
    imageBytes: { state: true },
    gcResult: { state: true },
    gcConfirm: { state: true },
    busy: { state: true }
  };

  query = "";
  snap: SettingsSnapshot | null = null;
  /** The last copy/reveal outcome. */
  note: string | null = null;
  usage: StorageSummary | null = null;
  /** The image cache's size (`image_list`), when the runtime has `images`. */
  imageBytes: number | null = null;
  gcResult: CmdResult | null = null;
  gcConfirm: CmdConfirm | null = null;
  busy = false;
  private imagesFor: SettingsSnapshot | null = null;

  static styles = [
    boxSizing,
    settingsStyles,
    css`
      .total {
        font-size: 20px;
        font-weight: 600;
      }
      .bar {
        height: 6px;
        border-radius: 3px;
        background: var(--border);
        overflow: hidden;
        display: flex;
        margin-top: 10px;
        gap: 0;
      }
      .bar i {
        display: block;
        height: 100%;
      }
      .legend {
        display: flex;
        flex-wrap: wrap;
        gap: 6px 14px;
        font-size: 11.5px;
        color: var(--text-muted);
        margin-top: 8px;
      }
      .legend span::before {
        content: "";
        display: inline-block;
        width: 8px;
        height: 8px;
        border-radius: 2px;
        margin-right: 6px;
        background: var(--c);
      }
      nsb-cmd-output {
        margin: 10px 0 0;
        max-height: none;
      }
    `
  ];

  connectedCallback(): void {
    super.connectedCallback();
    void this.loadUsage();
  }

  protected updated(changed: Map<PropertyKey, unknown>): void {
    if (changed.has("snap") && this.snap && this.imagesFor !== this.snap) {
      this.imagesFor = this.snap;
      void this.loadImages();
    }
  }

  async loadUsage(): Promise<void> {
    try {
      this.usage = await storageSummary();
    } catch (err) {
      this.note = `Could not measure the disk usage: ${toApiError(err).message}`;
    }
  }

  private async loadImages(): Promise<void> {
    if (!this.snap?.runtime?.capabilities.includes("images")) {
      this.imageBytes = null;
      return;
    }
    try {
      this.imageBytes = (await imageList()).reduce((sum, i) => sum + i.size_bytes, 0);
    } catch (err) {
      this.note = `Could not list the image cache: ${toApiError(err).message}`;
    }
  }

  /** Preview (`/gc --dry-run`) or ask (`/gc`, which answers with a confirm). */
  private async gc(dryRun: boolean): Promise<void> {
    this.busy = true;
    try {
      const { result, confirm } = gcOutcome(await commandRun(dryRun ? "/gc --dry-run" : "/gc"));
      this.gcResult = result;
      this.gcConfirm = confirm;
    } catch (err) {
      this.gcResult = { kind: "text", text: toApiError(err).message, error: true };
    } finally {
      this.busy = false;
    }
  }

  private async gcConfirmed(c: CmdConfirm): Promise<void> {
    this.gcConfirm = null;
    this.busy = true;
    try {
      this.gcResult = gcOutcome(await commandConfirm(c.action)).result;
      void this.loadUsage();
    } catch (err) {
      this.gcResult = { kind: "text", text: toApiError(err).message, error: true };
    } finally {
      this.busy = false;
    }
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

  private renderUsage() {
    const q = this.query;
    const u = this.usage;
    const total = u?.total_bytes ?? 0;
    return html`<section class="card" aria-label="Disk usage">
      ${cardTitle("storage", "Disk usage", q)}
      <p class="hint">
        Everything under <span class="mono">${u?.home ?? this.snap?.nanosb_home ?? "NANOSB_HOME"}</span>${u?.disk_free_bytes != null ? ` · ${bytes(u.disk_free_bytes)} free on this disk` : ""}.
      </p>
      ${u
        ? html`<div class="total">${bytes(total)}</div>
            <div class="bar" role="img" aria-label="Disk usage by directory">
              ${u.categories.map((c) => html`<i style="width:${total > 0 ? (100 * c.bytes) / total : 0}%;background:${CATEGORY_COLOR[c.label] ?? "#8f8999"}"></i>`)}
            </div>
            <div class="legend">${u.categories.map((c) => html`<span style="--c:${CATEGORY_COLOR[c.label] ?? "#8f8999"}">${title(c.label)} ${bytes(c.bytes)}</span>`)}</div>`
        : html`<div class="muted">Measuring…</div>`}
      ${settingRow(
        "storage",
        "Image cache",
        q,
        this.imageBytes === null ? html`<span class="muted">Needs the runtime's <span class="mono">images</span> capability</span>` : bytes(this.imageBytes)
      )}
    </section>`;
  }

  private renderCleanup() {
    const q = this.query;
    return html`<section class="card" aria-label="Cleanup">
      ${cardTitle("storage", "Cleanup", q)}
      <p class="hint">Removes only stopped sandboxes this app created (<span class="mono">/gc</span>); asks first.</p>
      <div class="actions">
        <button class="btn" ?disabled=${this.busy} @click=${() => void this.gc(true)}>Preview cleanup</button>
        <button class="btn danger" ?disabled=${this.busy} @click=${() => void this.gc(false)}>Clean up…</button>
      </div>
      ${this.gcResult ? html`<nsb-cmd-output .result=${this.gcResult} @nsb-dismiss=${() => (this.gcResult = null)}></nsb-cmd-output>` : nothing}
      <nsb-cmd-confirm
        .confirm=${this.gcConfirm}
        @nsb-cancel=${() => (this.gcConfirm = null)}
        @nsb-confirm=${() => this.gcConfirm && void this.gcConfirmed(this.gcConfirm)}
      ></nsb-cmd-confirm>
    </section>`;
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
      </section>
      ${this.renderUsage()} ${this.renderCleanup()}`;
  }
}

customElements.define("nsb-settings-storage", NsbSettingsStorage);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-settings-storage": NsbSettingsStorage;
  }
}
