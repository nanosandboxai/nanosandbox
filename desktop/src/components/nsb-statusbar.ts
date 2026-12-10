import { LitElement, css, html, nothing } from "lit";
import { boxSizing } from "../styles/shared";
import type { ApiError } from "../ipc/bindings/ApiError";
import type { AppBootstrap } from "../ipc/bindings/AppBootstrap";
import type { HostCapacityDto } from "../ipc/bindings/HostCapacityDto";
import type { RuntimeState } from "../ipc/bindings/RuntimeState";
import { isStarting, runtimeStateLabel } from "../runtime-state";
import { gibShort, majorMinor } from "../format";

export type ConnectionState = "connecting" | "connected" | "incompatible" | "unavailable";

export function connectionState(bootstrap: AppBootstrap | null, error: ApiError | null, runtime: RuntimeState | null = null): ConnectionState {
  if (isStarting(runtime)) return "connecting";
  if (runtime?.kind === "NeedsAttention") return "unavailable";
  if (error) return error.code === "RuntimeIncompatible" ? "incompatible" : "unavailable";
  if (!bootstrap) return "connecting";
  return bootstrap.runtime.compatible ? "connected" : "incompatible";
}

const DOT: Record<ConnectionState, string> = {
  connecting: "i",
  connected: "",
  incompatible: "w",
  unavailable: "e"
};

/** Tooltips for status-bar values the runtime does not report yet. */
export const CPU_UNKNOWN = "Host CPU usage is not reported by the runtime yet";
export const ADMITS_UNKNOWN = "Admission headroom is not reported by the runtime yet";

/**
 * 24 px status bar (sketch `.status`): runtime/protocol with a connection
 * dot, running/starting counts; right: CPU and RAM with mini meters and the
 * admission headroom.
 */
export class NsbStatusbar extends LitElement {
  static properties = {
    bootstrap: { attribute: false },
    error: { attribute: false },
    runtimeState: { attribute: false },
    running: { type: Number },
    starting: { type: Number }
  };

  bootstrap: AppBootstrap | null = null;
  error: ApiError | null = null;
  /** The runtime's lifecycle: Starting / Restarting / Needs attention replace the version. */
  runtimeState: RuntimeState | null = null;
  /** Running sandboxes, or `null` before the list is known. */
  running: number | null = null;
  /** Starting sandboxes (shown when > 0). */
  starting = 0;

  static styles = css`
    ${boxSizing}
    :host {
      display: flex;
      align-items: center;
      gap: 16px;
      height: 24px;
      padding: 0 12px;
      border-top: 1px solid var(--border-subtle);
      background: #0d0c11;
      color: var(--text-muted);
      font: 11px var(--mono);
      white-space: nowrap;
      overflow: hidden;
    }
    .r {
      margin-left: auto;
      display: flex;
      gap: 16px;
    }
    .dot {
      width: 7px;
      height: 7px;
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
    .meter {
      display: inline-block;
      width: 46px;
      height: 4px;
      border-radius: 2px;
      background: var(--border);
      vertical-align: middle;
      margin-left: 4px;
      overflow: hidden;
    }
    .meter i {
      display: block;
      height: 100%;
      background: var(--text-subtle);
    }
  `;

  private renderRuntime() {
    const rt = this.bootstrap?.runtime;
    const label = runtimeStateLabel(this.runtimeState);
    if (label) return html`${label}`;
    if (this.error) return html`runtime ${this.error.code === "RuntimeIncompatible" ? "incompatible" : "unavailable"}`;
    if (!rt) return html`runtime …`;
    const version = `runtime ${rt.runtime_version} · protocol ${majorMinor(rt.protocol_version)}`;
    return rt.compatible ? html`${version}` : html`${version} · incompatible`;
  }

  private renderMemory(host: HostCapacityDto) {
    const total = host.memory_total_bytes;
    if (total === null || total <= 0) return nothing;
    const avail = host.memory_available_bytes;
    if (avail === null) return html`<span>RAM ${gibShort(total)} GB</span>`;
    const used = Math.max(0, total - avail);
    const pct = Math.round((used / total) * 100);
    return html`<span
      >RAM ${gibShort(used)}/${gibShort(total)} GB<span class="meter"><i style="width:${pct}%"></i></span
    ></span>`;
  }

  render() {
    const state = connectionState(this.bootstrap, this.error, this.runtimeState);
    const host = this.bootstrap?.host;
    return html`
      <span title=${state}><span class="dot ${DOT[state]}"></span> ${this.renderRuntime()}</span>
      ${this.running === null
        ? nothing
        : html`<span>${this.running} running${this.starting > 0 ? ` · ${this.starting} starting` : ""}</span>`}
      <span class="r">
        ${host
          ? html`<span title="${CPU_UNKNOWN} (${host.cpu_count} cores)"
                >CPU —<span class="meter"><i style="width:0%"></i></span></span
              >${this.renderMemory(host)}<span title=${ADMITS_UNKNOWN}>admits —</span>`
          : nothing}
      </span>
    `;
  }
}

customElements.define("nsb-statusbar", NsbStatusbar);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-statusbar": NsbStatusbar;
  }
}
