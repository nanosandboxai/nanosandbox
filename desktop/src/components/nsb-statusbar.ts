import { LitElement, css, html, nothing } from "lit";
import type { ApiError } from "../ipc/bindings/ApiError";
import type { AppBootstrap } from "../ipc/bindings/AppBootstrap";
import type { HostCapacityDto } from "../ipc/bindings/HostCapacityDto";
import { gib } from "../format";

export type ConnectionState = "connecting" | "connected" | "incompatible" | "unavailable";

export function connectionState(bootstrap: AppBootstrap | null, error: ApiError | null): ConnectionState {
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

/** 24 px status bar: runtime version, connection state, host capacity. */
export class NsbStatusbar extends LitElement {
  static properties = {
    bootstrap: { attribute: false },
    error: { attribute: false },
    running: { type: Number }
  };

  bootstrap: AppBootstrap | null = null;
  error: ApiError | null = null;
  /** Running sandboxes, or `null` before the list is known. */
  running: number | null = null;

  static styles = css`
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
      margin-right: 6px;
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
    if (this.error) return html`runtime ${this.error.code === "RuntimeIncompatible" ? "incompatible" : "unavailable"}`;
    if (!rt) return html`runtime …`;
    return html`runtime ${rt.runtime_version} · protocol ${rt.protocol_version}`;
  }

  private renderMemory(host: HostCapacityDto) {
    const total = host.memory_total_bytes;
    if (total === null || total <= 0) return nothing;
    const avail = host.memory_available_bytes;
    if (avail === null) return html`<span>RAM ${gib(total)} GB</span>`;
    const used = Math.max(0, total - avail);
    const pct = Math.round((used / total) * 100);
    return html`<span
      >RAM ${gib(used)}/${gib(total)} GB<span class="meter"><i style="width:${pct}%"></i></span
    ></span>`;
  }

  render() {
    const state = connectionState(this.bootstrap, this.error);
    const host = this.bootstrap?.host;
    return html`
      <span><span class="dot ${DOT[state]}"></span>${this.renderRuntime()}</span>
      <span>${state}</span>
      ${this.running === null ? nothing : html`<span>${this.running} running</span>`}
      <span class="r">
        ${host ? html`<span>CPU ${host.cpu_count} cores</span>${this.renderMemory(host)}` : nothing}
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
