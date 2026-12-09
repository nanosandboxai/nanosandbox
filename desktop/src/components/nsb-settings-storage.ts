import { LitElement, css, html, nothing } from "lit";
import { notify } from "../notices";
import { notifyError } from "../errors";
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
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/chip";
import "@nanosandbox/ui/dialog";
import { cardHit, findRow } from "./settings-row";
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
 * cleanup: Preview = `/gc --dry-run`, Clean up = `/gc` with its confirm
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
    asking: { state: true },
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
  /** `/gc`'s confirm (kept while its dialog fades out). */
  gcConfirm: CmdConfirm | null = null;
  /** The cleanup dialog is open. */
  asking = false;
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
      ul {
        margin: 0;
        padding: 8px 10px 8px 26px;
        max-height: 180px;
        overflow: auto;
        border: 1px solid var(--border);
        border-radius: 8px;
        background: var(--bg-elevated);
        font: 11.5px/1.6 var(--mono);
        color: var(--text-subtle);
        overflow-wrap: anywhere;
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
      if (confirm) this.gcConfirm = confirm;
      this.asking = confirm !== null;
    } catch (err) {
      this.gcResult = { kind: "text", text: toApiError(err).message, error: true };
    } finally {
      this.busy = false;
    }
  }

  /** The cleanup dialog closed: run `/gc` when its button closed it. */
  private async gcClosed(value: string): Promise<void> {
    this.asking = false;
    const c = this.gcConfirm;
    if (value !== "confirm" || !c) return;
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
    } catch (err) {
      notifyError("Could not show it in the file manager", err, { source: "settings" });
    }
  }

  private async copy(path: string): Promise<void> {
    try {
      await navigator.clipboard.writeText(path);
      notify({ tone: "success", title: "Path copied", detail: path, source: "settings" });
    } catch (err) {
      notifyError("Could not copy the path", err, { source: "settings" });
    }
  }

  private renderRuntime(s: SettingsSnapshot) {
    const q = this.query;
    const rt = s.runtime;
    if (!rt) return html`<div class="notice" role="alert">No runtime: ${s.runtime_error?.message ?? "unknown"}</div>`;
    return html`${rt.outdated ? html`<div class="warnbox" role="alert">${outdatedMessage(rt.runtime_version, rt.app_version)}</div>` : nothing}
      ${findRow("storage", "Version", q, html`<span>${rt.runtime_version} · protocol ${rt.protocol_version}</span>${rt.compatible ? nothing : html`<nsb-chip tone="error">incompatible</nsb-chip>`}`)}
      ${findRow("storage", "Source", q, html`<span>${SOURCE_LABEL[rt.source]}</span>`)}
      ${findRow("storage", "Helper socket", q, html`<span class="mono">${rt.helper_socket}</span>`)}
      ${findRow("storage", "Capabilities", q, html`${rt.capabilities.map((c) => html`<nsb-chip>${c}</nsb-chip>`)}`)}`;
  }

  private renderPaths(s: SettingsSnapshot) {
    return pathRows(s).map((r) =>
      findRow(
        "storage",
        r.label,
        this.query,
        html`<span class="mono">${r.path}</span>
          <nsb-button size="sm" variant="outline" label="Reveal ${r.label}" @click=${() => void this.reveal(r.reveal)}>Reveal</nsb-button>
          <nsb-button size="sm" variant="outline" label="Copy ${r.label} path" @click=${() => void this.copy(r.path)}>Copy</nsb-button>`,
        r.detail
      )
    );
  }

  private renderUsage() {
    const q = this.query;
    const u = this.usage;
    const total = u?.total_bytes ?? 0;
    return html`<nsb-card role="region" aria-label="Disk usage" heading="Disk usage" class=${cardHit("storage", "Disk usage", q)} data-setting="Disk usage">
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
      ${findRow(
        "storage",
        "Image cache",
        q,
        this.imageBytes === null ? html`<span class="muted">Needs the runtime's <span class="mono">images</span> capability</span>` : html`<span>${bytes(this.imageBytes)}</span>`
      )}
    </nsb-card>`;
  }

  private renderCleanup() {
    const q = this.query;
    const c = this.gcConfirm;
    return html`<nsb-card role="region" aria-label="Cleanup" heading="Cleanup" class=${cardHit("storage", "Cleanup", q)} data-setting="Cleanup">
      <p class="hint">Removes only stopped sandboxes this app created (<span class="mono">/gc</span>); asks first.</p>
      <div class="actions">
        <nsb-button ?disabled=${this.busy} @click=${() => void this.gc(true)}>Preview cleanup</nsb-button>
        <nsb-button variant="danger" ?disabled=${this.busy} @click=${() => void this.gc(false)}>Clean up</nsb-button>
      </div>
      ${this.gcResult ? html`<nsb-cmd-output .result=${this.gcResult} @nsb-dismiss=${() => (this.gcResult = null)}></nsb-cmd-output>` : nothing}
      <nsb-dialog
        heading=${c?.title ?? ""}
        tone="danger"
        .open=${this.asking}
        @close=${(e: CustomEvent<{ value: string }>) => void this.gcClosed(e.detail.value)}
      >
        ${c?.body ?? ""}
        ${c && c.items.length > 0 ? html`<ul slot="body" aria-label="Affected">${c.items.map((i) => html`<li>${i}</li>`)}</ul>` : nothing}
        <nsb-button slot="actions" data-close="cancel">Cancel</nsb-button>
        <nsb-button slot="actions" variant="danger" solid data-close="confirm">${c?.confirm ?? ""}</nsb-button>
      </nsb-dialog>
    </nsb-card>`;
  }

  render() {
    const s = this.snap;
    const q = this.query;
    return html`<nsb-section heading="Runtime &amp; storage" sub="The shared runtime helper and what Nanosandbox keeps on disk.">
      ${this.note ? html`<div class="note" role="status">${this.note}</div>` : nothing}
      <nsb-card
        role="region"
        aria-label="Runtime"
        heading="Runtime"
        hint="One helper serves every Nanosandbox front end on this NANOSB_HOME (CLI, TUI, SDKs, this app), so the app never restarts or stops it."
        class=${cardHit("storage", "Runtime", q)}
        data-setting="Runtime"
      >
        ${s ? this.renderRuntime(s) : nothing}
      </nsb-card>
      <nsb-card role="region" aria-label="Data location" heading="Data location" hint="Where Nanosandbox and this app keep their files." class=${cardHit("storage", "Data location", q)} data-setting="Data location">
        ${s ? this.renderPaths(s) : nothing}
      </nsb-card>
      ${this.renderUsage()} ${this.renderCleanup()}
    </nsb-section>`;
  }
}

customElements.define("nsb-settings-storage", NsbSettingsStorage);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-settings-storage": NsbSettingsStorage;
  }
}
