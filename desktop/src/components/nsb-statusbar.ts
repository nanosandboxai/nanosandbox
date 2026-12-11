import { LitElement, css, html, nothing } from "lit";
import { boxSizing } from "../styles/shared";
import type { ApiError } from "../ipc/bindings/ApiError";
import type { AppBootstrap } from "../ipc/bindings/AppBootstrap";
import type { HostCapacityDto } from "../ipc/bindings/HostCapacityDto";
import type { RuntimeState } from "../ipc/bindings/RuntimeState";
import { isStarting } from "../runtime-state";
import { runtimeChip } from "../runtime-actions";
import { openSettings } from "../errors";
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

/** Tooltips for status-bar values the runtime does not report yet. */
export const CPU_UNKNOWN = "Host CPU usage is not reported by the runtime yet";
export const ADMITS_UNKNOWN = "Admission headroom is not reported by the runtime yet";

/**
 * 24 px status bar (sketch `.status`): the runtime chip (a dot and Starting /
 * Running / Restarting / Needs attention; a click opens Settings → Runtime &
 * storage), runtime/protocol, running/starting counts; right: CPU and RAM
 * with mini meters and the admission headroom.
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
    .runtime {
      display: inline-flex;
      align-items: center;
      gap: 12px;
    }
    .r {
      margin-left: auto;
      display: flex;
      gap: 16px;
    }
    .rt {
      all: unset;
      display: inline-flex;
      align-items: center;
      gap: 6px;
      height: 24px;
      margin: 0 -6px;
      padding: 0 6px;
      border-radius: 4px;
      /* The bar's own colour: it stays dark in both themes. */
      color: inherit;
      cursor: pointer;
      transition: background var(--motion-fast, 120ms) var(--ease-standard, ease);
    }
    .rt:hover {
      background: var(--bg-elevated);
      color: var(--text);
    }
    .rt:focus-visible {
      outline: 2px solid var(--border-focus);
      outline-offset: -2px;
    }
    .rt.e {
      color: var(--err);
    }
    .dot {
      flex: none;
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

  /** runtime x.y.z · protocol a.b, when known. */
  private renderVersion() {
    const rt = this.bootstrap?.runtime;
    if (!rt) return nothing;
    return html`<span>runtime ${rt.runtime_version} · protocol ${majorMinor(rt.protocol_version)}</span>`;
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
    const chip = runtimeChip(this.runtimeState, state);
    const host = this.bootstrap?.host;
    return html`
      <span class="runtime">
        <button
          class="rt ${DOT[chip.tone]}"
          data-state=${state}
          title="Open Runtime & storage"
          aria-label=${`Runtime: ${chip.label}. Open Runtime & storage`}
          @click=${() => openSettings("storage")}
        >
          <span class="dot ${DOT[chip.tone]}"></span>${chip.label}
        </button>
        ${this.renderVersion()}
      </span>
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
