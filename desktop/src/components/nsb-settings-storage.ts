import { LitElement, css, html, nothing } from "lit";
import { notify } from "../notices";
import { errorText, notifyError } from "../errors";
import { boxSizing } from "../styles/shared";
import { commandConfirm, commandRun, imageList, runtimeInfo, settingsReveal, toApiError } from "../ipc/client";
import type { RuntimeInfo } from "../ipc/bindings/RuntimeInfo";
import type { RuntimeState } from "../ipc/bindings/RuntimeState";
import { confirmFor, openHelperLog, runRuntimeAction, runtimeChip, type RuntimeAction, type RuntimeConfirm } from "../runtime-actions";
import { renderRuntimeConfirm } from "./runtime-confirm";
import type { CommandOutcome } from "../ipc/bindings/CommandOutcome";
import type { RuntimeSource } from "../ipc/bindings/RuntimeSource";
import type { SettingsPath } from "../ipc/bindings/SettingsPath";
import type { SettingsSnapshot } from "../ipc/bindings/SettingsSnapshot";
import type { StorageSummary } from "../ipc/bindings/StorageSummary";
import { storageSummary } from "../ipc/settings";
import { ago, bytes, outdatedMessage } from "../format";
import "./nsb-cmd-output";
import type { CmdConfirm, CmdResult } from "./nsb-cmd-output";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/chip";
import "@nanosandbox/ui/dialog";
import "@nanosandbox/ui/status-dot";
import { cardHeading, cardHit, findRow } from "./settings-row";
import { settingsStyles } from "./settings.styles";

/** How the Settings page names where the helper came from. */
export const SOURCE_LABEL: Record<RuntimeSource, string> = {
  Running: "Running (already started, shared)",
  SpawnedBundled: "Started by the app (its own runtime)",
  SpawnedInstalled: "Started by the app (installed runtime)"
};

interface PathRow {
  label: string;
  path: string;
  reveal: SettingsPath;
  detail?: string;
}

/** Where the helper came from: the app's own start (its own runtime / an installed one) when it still serves, else shared. */
export function sourceLabel(status: RuntimeSource, info: RuntimeInfo | null): string {
  if (!info) return SOURCE_LABEL[status];
  return info.started_by_app && info.spawned ? SOURCE_LABEL[info.spawned] : SOURCE_LABEL.Running;
}

/** The app's runtime folder and the version of its helper, or why there is none (a dev build). */
export function runtimeFolderText(info: Pick<RuntimeInfo, "runtime_dir" | "runtime_dir_version">): string {
  if (!info.runtime_dir) return "None: a development build uses NANOSB_RUNTIME_BIN, NANOSB_HOME/bin or PATH";
  return info.runtime_dir_version ? `${info.runtime_dir} · v${info.runtime_dir_version}` : info.runtime_dir;
}

/** "Not this session" or `14:02 · 2h ago`. */
export function lastRestartText(ms: number | null, now: number = Date.now()): string {
  if (ms === null) return "Not since the app started";
  const time = new Date(ms).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
  const when = ago(ms, now);
  return when ? `${time} · ${when}` : time;
}

/** The status dot's tone for a chip tone. */
const DOT_TONE = { ok: "ok", idle: "idle", warn: "warn", err: "error" } as const;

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
  images: "var(--accent-2)",
  sandboxes: "var(--accent)",
  clones: "var(--ok)",
  sessions: "var(--warn)",
  bundles: "var(--text-muted)"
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
 * Settings → Runtime & storage: the shared helper — its state, version,
 * source and last restart, with Restart runtime (asks first while sandboxes
 * run), Repair installation (always asks) and Open helper log — and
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
    busy: { state: true },
    runtimeState: { attribute: false },
    info: { state: true },
    rtBusy: { state: true },
    rtAsk: { state: true },
    rtAsking: { state: true }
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
  /** The runtime's lifecycle (from the shell): a change reloads `info`. */
  runtimeState: RuntimeState | null = null;
  /** `runtime_info`, when it answered. */
  info: RuntimeInfo | null = null;
  /** A restart or repair from this page is in flight. */
  rtBusy = false;
  /** The runtime confirm (kept while its dialog fades out). */
  rtAsk: RuntimeConfirm | null = null;
  rtAsking = false;
  private imagesFor: SettingsSnapshot | null = null;

  static styles = [
    boxSizing,
    settingsStyles,
    css`
      .total {
        font-size: var(--fs-xl);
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
        font-size: var(--fs-xs);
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
        border-radius: var(--radius-md);
        background: var(--bg-elevated);
        font: var(--fs-xs)/1.6 var(--mono);
        color: var(--text-subtle);
        overflow-wrap: anywhere;
      }
    `
  ];

  connectedCallback(): void {
    super.connectedCallback();
    void this.loadUsage();
    void this.loadInfo();
  }

  protected updated(changed: Map<PropertyKey, unknown>): void {
    if (changed.has("runtimeState") && changed.get("runtimeState") !== undefined) void this.loadInfo();
    if (changed.has("snap") && this.snap && this.imagesFor !== this.snap) {
      this.imagesFor = this.snap;
      void this.loadImages();
    }
  }

  async loadUsage(): Promise<void> {
    try {
      this.usage = await storageSummary();
    } catch (err) {
      this.note = `Could not measure the disk usage: ${errorText(err)}`;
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
      this.note = `Could not list the image cache: ${errorText(err)}`;
    }
  }

  /**
   * `fresh`: count the other clients now (for a confirm). Returns what it
   * read, or null when `runtime_info` failed (`this.info` keeps the last).
   */
  async loadInfo(fresh = false): Promise<RuntimeInfo | null> {
    try {
      this.info = await runtimeInfo(fresh);
      return this.info;
    } catch (err) {
      // The rows fall back to the snapshot (an older core, or no answer yet).
      console.info(`nanosb: no runtime info: ${toApiError(err).message}`);
      return null;
    }
  }

  /** Restart runtime / Repair installation: ask first when it says so (a fresh sandbox count). */
  private async askRuntime(what: RuntimeAction): Promise<void> {
    if (this.rtBusy || this.rtAsking) return;
    // Busy from the click on: a second click while runtime_info loads
    // neither opens the confirm twice nor restarts twice.
    this.rtBusy = true;
    // Decide from the fresh facts only: when they fail, what the card
    // showed earlier may be stale, so the confirm treats them as unknown.
    const ask = confirmFor(what, await this.loadInfo(true), 0);
    this.rtBusy = false;
    if (!ask) {
      void this.runtimeAction(what);
      return;
    }
    this.rtAsk = ask;
    this.rtAsking = true;
  }

  private async runtimeAction(what: RuntimeAction): Promise<void> {
    this.rtBusy = true;
    try {
      await runRuntimeAction(what);
      await this.loadInfo();
    } finally {
      this.rtBusy = false;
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
      this.gcResult = { kind: "text", text: errorText(err), error: true };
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
      this.gcResult = { kind: "text", text: errorText(err), error: true };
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

  private renderState() {
    const state = this.info?.state ?? this.runtimeState;
    const chip = runtimeChip(state, this.snap?.runtime ? (this.snap.runtime.compatible ? "connected" : "incompatible") : "unavailable");
    const moving = state?.kind === "Starting" || state?.kind === "Restarting";
    return findRow(
      "storage",
      "State",
      this.query,
      html`<nsb-status-dot tone=${DOT_TONE[chip.tone]} ?pulse=${moving}>${chip.label}</nsb-status-dot>`,
      state?.kind === "NeedsAttention" ? state.reason : undefined
    );
  }

  private renderControls() {
    const info = this.info;
    const busy = this.rtBusy;
    return findRow(
      "storage",
      "Controls",
      this.query,
      html`<nsb-button size="sm" variant="outline" label="Restart runtime" ?disabled=${busy} @click=${() => void this.askRuntime("restart")}>Restart runtime</nsb-button>
        <nsb-button
          size="sm"
          variant="outline"
          label="Repair installation"
          ?disabled=${busy || info?.can_repair === false}
          title=${info?.can_repair === false ? "This build has no bundled runtime to repair from" : ""}
          @click=${() => void this.askRuntime("repair")}
          >Repair installation</nsb-button
        >
        <nsb-button size="sm" variant="outline" label="Open helper log" @click=${() => void openHelperLog()}>Open helper log</nsb-button>`,
      "Sandboxes keep running; their terminals reconnect."
    );
  }

  private renderRuntime(s: SettingsSnapshot) {
    const q = this.query;
    const rt = s.runtime;
    if (!rt) {
      return html`${this.renderState()}
        <div class="notice" role="alert">No runtime: ${s.runtime_error?.message ?? "unknown"}</div>
        ${this.renderControls()}`;
    }
    return html`${rt.outdated
        ? html`<div class="warnbox with-action" role="alert">
            <span>${outdatedMessage(rt.runtime_version, rt.app_version)}</span>
            <nsb-button size="sm" variant="ghost" ?disabled=${this.rtBusy} @click=${() => void this.askRuntime("restart")}>Restart runtime</nsb-button>
          </div>`
        : nothing}
      ${this.renderState()}
      ${findRow("storage", "Version", q, html`<span>${rt.runtime_version} · protocol ${rt.protocol_version}</span>${rt.compatible ? nothing : html`<nsb-chip tone="error">incompatible</nsb-chip>`}`)}
      ${findRow("storage", "Source", q, html`<span>${sourceLabel(rt.source, this.info)}</span>`)}
      ${this.info ? findRow("storage", "Runtime folder", q, html`<span class="mono">${runtimeFolderText(this.info)}</span>`) : nothing}
      ${findRow("storage", "Last restart", q, html`<span>${lastRestartText(this.info?.last_restart_ms ?? null)}</span>`)}
      ${findRow("storage", "Helper socket", q, html`<span class="mono">${rt.helper_socket}</span>`)}
      ${findRow("storage", "Capabilities", q, html`${rt.capabilities.map((c) => html`<nsb-chip>${c}</nsb-chip>`)}`)}
      ${this.renderControls()}`;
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
      ${cardHeading("storage", "Disk usage", q)}
      <p class="hint">
        Everything under <span class="mono">${u?.home ?? this.snap?.nanosb_home ?? "NANOSB_HOME"}</span>${u?.disk_free_bytes != null ? ` · ${bytes(u.disk_free_bytes)} free on this disk` : ""}.
      </p>
      ${u
        ? html`<div class="total">${bytes(total)}</div>
            <div class="bar" role="img" aria-label="Disk usage by directory">
              ${u.categories.map((c) => html`<i style="width:${total > 0 ? (100 * c.bytes) / total : 0}%;background:${CATEGORY_COLOR[c.label] ?? "var(--text-muted)"}"></i>`)}
            </div>
            <div class="legend">${u.categories.map((c) => html`<span style="--c:${CATEGORY_COLOR[c.label] ?? "var(--text-muted)"}">${title(c.label)} ${bytes(c.bytes)}</span>`)}</div>`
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
      ${cardHeading("storage", "Cleanup", q)}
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
    return html`<nsb-section heading="Runtime &amp; storage" sub="The app's runtime helper and what Nanosandbox keeps on disk.">
      ${this.note ? html`<div class="note" role="status">${this.note}</div>` : nothing}
      <nsb-card
        role="region"
        aria-label="Runtime"
        heading="Runtime"
        hint="The app runs its own helper from its own runtime folder; sandboxes and images on this NANOSB_HOME are shared with the CLI and TUI. On quit the app stops it only if it started it, no sandbox runs and nothing else is connected."
        class=${cardHit("storage", "Runtime", q)}
        data-setting="Runtime"
      >
        ${cardHeading("storage", "Runtime", q)}
        ${s ? this.renderRuntime(s) : nothing}
      </nsb-card>
      <nsb-card role="region" aria-label="Data location" heading="Data location" hint="Where Nanosandbox and this app keep their files." class=${cardHit("storage", "Data location", q)} data-setting="Data location">
        ${cardHeading("storage", "Data location", q)}
        ${s ? this.renderPaths(s) : nothing}
      </nsb-card>
      ${this.renderUsage()} ${this.renderCleanup()}
      ${renderRuntimeConfirm(this.rtAsk, this.rtAsking, (action) => {
        this.rtAsking = false;
        if (action) void this.runtimeAction(action);
      })}
    </nsb-section>`;
  }
}

customElements.define("nsb-settings-storage", NsbSettingsStorage);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-settings-storage": NsbSettingsStorage;
  }
}
