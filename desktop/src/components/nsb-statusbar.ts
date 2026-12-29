import { LitElement, css, html, nothing } from "lit";
import { boxSizing } from "../styles/shared";
import type { ApiError } from "../ipc/bindings/ApiError";
import type { AppBootstrap } from "../ipc/bindings/AppBootstrap";
import type { HostCapacityDto } from "../ipc/bindings/HostCapacityDto";
import type { RuntimeState } from "../ipc/bindings/RuntimeState";
import { isStarting } from "../runtime-state";
import { runtimeChip } from "../runtime-actions";
import { openSettings } from "../errors";
import "@nanosandbox/ui/button";
import { gibShort, majorMinor } from "../format";

export type ConnectionState = "connecting" | "connected" | "incompatible" | "unavailable";

export function connectionState(bootstrap: AppBootstrap | null, error: ApiError | null, runtime: RuntimeState | null = null): ConnectionState {
  if (isStarting(runtime)) return "connecting";
  if (runtime?.kind === "NeedsAttention") return "unavailable";
  if (error) return error.code === "RuntimeIncompatible" ? "incompatible" : "unavailable";
  if (!bootstrap) return "connecting";
  return bootstrap.runtime.compatible ? "connected" : "incompatible";
}

/** The chip tone's dot class. */
const DOT = { ok: "", idle: "i", warn: "w", err: "e" } as const;


/**
 * The foot of the menu: the runtime chip (a dot and Starting / Running /
 * Restarting / Needs attention; a click opens Settings → Runtime &
 * storage), runtime/protocol, running/starting counts and the host's RAM
 * with a meter. In the slim menu only the dot shows. Host CPU usage and
 * admission headroom are left out until the runtime reports them (never a
 * placeholder).
 */
export class NsbStatusbar extends LitElement {
  static properties = {
    bootstrap: { attribute: false },
    error: { attribute: false },
    runtimeState: { attribute: false },
    running: { type: Number },
    starting: { type: Number },
    slim: { type: Boolean, reflect: true }
  };

  bootstrap: AppBootstrap | null = null;
  error: ApiError | null = null;
  /** The runtime's lifecycle: Starting / Restarting / Needs attention replace the version. */
  runtimeState: RuntimeState | null = null;
  /** Running sandboxes, or `null` before the list is known. */
  running: number | null = null;
  /** Starting sandboxes (shown when > 0). */
  starting = 0;
  /** The menu is slim: only the runtime's dot shows (the rest is its tooltip). */
  slim = false;

  static styles = css`
    ${boxSizing}
    :host {
      display: grid;
      gap: 5px;
      padding: 7px 12px 9px;
      border: 1px solid var(--border);
      border-radius: var(--radius-md);
      color: var(--text-muted);
      font: var(--fs-xs)/1.4 var(--sans);
      min-width: 0;
    }
    .runtime {
      display: flex;
      align-items: center;
      gap: 8px;
      min-width: 0;
    }
    .v {
      min-width: 0;
      overflow: hidden;
      text-overflow: ellipsis;
      white-space: nowrap;
      font-size: var(--fs-micro);
    }
    /* The kit's ghost button (states, focus ring, hover layer), flush with the card's text. */
    nsb-button.rt {
      flex: none;
      margin-left: -8px;
    }
    nsb-button.rt::part(control) {
      min-height: 24px;
      height: 24px;
      padding: 0 8px;
      font-size: var(--fs-xs);
    }
    nsb-button.rt.e {
      --text-subtle: var(--err);
    }
    .dot {
      flex: none;
      width: 8px;
      height: 8px;
      border-radius: 50%;
      display: inline-block;
      background: var(--ok);
    }
    .dot.w {
      background: var(--warn);
    }
    .dot.e {
      background: var(--err);
    }
    .dot.i {
      background: var(--idle);
    }
    .ram {
      display: grid;
      gap: 5px;
      font-variant-numeric: tabular-nums;
    }
    .meter {
      display: block;
      height: 4px;
      border-radius: var(--radius-full);
      background: var(--border);
      overflow: hidden;
    }
    .meter i {
      display: block;
      height: 100%;
      border-radius: inherit;
      background: var(--accent);
    }
    :host([slim]) {
      justify-items: center;
      padding: 0;
      border: 0;
    }
    :host([slim]) :is(.v, .count, .ram, .word) {
      display: none;
    }
    :host([slim]) nsb-button.rt {
      margin: 0;
    }
  `;

  /** runtime x.y.z · protocol a.b, when known. */
  private renderVersion() {
    const rt = this.bootstrap?.runtime;
    if (!rt) return nothing;
    return html`<span class="v">runtime ${rt.runtime_version} · protocol ${majorMinor(rt.protocol_version)}</span>`;
  }

  private renderMemory(host: HostCapacityDto) {
    const total = host.memory_total_bytes;
    if (total === null || total <= 0) return nothing;
    const avail = host.memory_available_bytes;
    if (avail === null) return html`<span class="ram">RAM ${gibShort(total)} GB</span>`;
    const used = Math.max(0, total - avail);
    const pct = Math.round((used / total) * 100);
    return html`<span class="ram"><span>RAM ${gibShort(used)}/${gibShort(total)} GB</span><span class="meter"><i style="width:${pct}%"></i></span></span>`;
  }

  render() {
    const state = connectionState(this.bootstrap, this.error, this.runtimeState);
    const chip = runtimeChip(this.runtimeState, state);
    const host = this.bootstrap?.host;
    const rt = this.bootstrap?.runtime;
    const title = this.slim && rt ? `${chip.label} · runtime ${rt.runtime_version}. Open Runtime & storage` : "Open Runtime & storage";
    return html`
      <span class="runtime">
        <nsb-button
          class="rt ${DOT[chip.tone]}"
          variant="ghost"
          size="sm"
          data-runtime=${state}
          title=${title}
          label=${`Runtime: ${chip.label}. Open Runtime & storage`}
          @click=${() => openSettings("storage")}
          ><span slot="icon" class="dot ${DOT[chip.tone]}"></span><span class="word">${chip.label}</span></nsb-button
        >
        ${this.renderVersion()}
      </span>
      ${this.running === null
        ? nothing
        : html`<span class="count">${this.running} running${this.starting > 0 ? ` · ${this.starting} starting` : ""}</span>`}
      ${host ? this.renderMemory(host) : nothing}
    `;
  }
}

customElements.define("nsb-statusbar", NsbStatusbar);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-statusbar": NsbStatusbar;
  }
}
