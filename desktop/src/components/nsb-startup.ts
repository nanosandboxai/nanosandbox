import { LitElement, css, html, nothing } from "lit";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/step";
import "./nsb-agent-icon";
import type { LaunchChecks } from "../ipc/bindings/LaunchChecks";
import type { LaunchStep } from "../ipc/bindings/LaunchStep";
import { notify } from "../notices";
import { notifyError } from "../errors";
import { offersRepair, startupSubtitle, startupTitle } from "../startup-screen";
import { boxSizing } from "../styles/shared";
import { barIcon, barIconStyles } from "./icons";

/**
 * The startup screen (sketch 6b–6d): the runtime's install and checks in
 * the open, in place of the window's body until they pass. The app mark,
 * the title and a mono subtitle, the five steps as kit `nsb-step` rows (a
 * failed step with its fix and the exact command in a box with Copy; the
 * later ones waiting), then the actions — while running only Show details;
 * on failure Check again, Repair installation (when the runtime files are
 * broken), Quit — and Show details' read-only log.
 *
 * Events (the shell acts): `nsb-startup-retry`, `nsb-startup-repair`,
 * `nsb-startup-quit`. `leaving` fades it out (Ready → the workspace).
 */
export class NsbStartup extends LitElement {
  static properties = {
    checks: { attribute: false },
    busy: { type: Boolean },
    leaving: { type: Boolean, reflect: true },
    details: { state: true }
  };

  checks: LaunchChecks | null = null;
  /** Check again / Repair is in flight. */
  busy = false;
  /** Fading out to the workspace. */
  leaving = false;
  /** Show details is open. */
  details = false;

  static styles = [
    boxSizing,
    barIconStyles,
    css`
      :host {
        display: flex;
        justify-content: center;
        align-items: center;
        overflow: auto;
        padding: 32px 24px;
        background: var(--bg-app);
        color: var(--text);
        opacity: 1;
        transition: opacity var(--motion-slow) var(--ease-standard);
      }
      :host([leaving]) {
        opacity: 0;
        pointer-events: none;
      }
      .col {
        width: min(520px, 100%);
        display: flex;
        flex-direction: column;
        gap: 20px;
      }
      header {
        display: flex;
        gap: 14px;
        align-items: center;
      }
      .logo {
        --agent-icon: 38px;
      }
      h1 {
        margin: 0;
        font-size: var(--fs-xl);
        font-weight: 600;
      }
      .sub {
        margin-top: 2px;
        color: var(--text-muted);
        font: var(--fs-sm)/18px var(--mono);
      }
      .steps {
        display: flex;
        flex-direction: column;
        gap: 14px;
        padding: 16px 18px;
        border: 1px solid var(--border);
        border-radius: var(--radius-lg);
        background: var(--bg-surface);
      }
      .fix {
        margin-top: 6px;
        color: var(--text-subtle);
        font-size: var(--fs-sm);
      }
      .cmd {
        margin-top: 6px;
        display: flex;
        align-items: center;
        gap: 8px;
        border: 1px solid var(--border);
        border-radius: var(--radius-sm);
        background: var(--bg-input);
        padding: 4px 4px 4px 10px;
        font: var(--fs-sm)/20px var(--mono);
      }
      .cmd code {
        flex: 1;
        min-width: 0;
        overflow-x: auto;
        white-space: nowrap;
        font: inherit;
      }
      .foot {
        display: flex;
        gap: 8px;
        align-items: center;
      }
      .foot .sp {
        flex: 1;
      }
      pre {
        margin: 0;
        max-height: 150px;
        overflow: auto;
        border: 1px solid var(--border-subtle);
        border-radius: var(--radius-md);
        background: var(--bg-term);
        padding: 10px 12px;
        color: var(--text-muted);
        font: var(--fs-xs)/17px var(--mono);
        white-space: pre-wrap;
      }
    `
  ];

  private emit(name: string): void {
    this.dispatchEvent(new CustomEvent(name, { bubbles: true, composed: true }));
  }

  private async copy(command: string): Promise<void> {
    try {
      await navigator.clipboard.writeText(command);
      notify({ tone: "success", title: "Command copied", source: "runtime" });
    } catch (err) {
      notifyError("Could not copy the command", err, { source: "runtime" });
    }
  }

  private renderStep(s: LaunchStep) {
    const p = s.status === "running" ? s.progress : null;
    const help = s.status === "failed" || s.status === "warning";
    return html`<nsb-step
      data-step=${s.id}
      status=${s.status}
      label=${s.label}
      detail=${s.detail}
      .value=${p ? p.done_bytes : undefined}
      .max=${p ? Math.max(p.total_bytes, 1) : 100}
    >
      ${help && s.fix ? html`<div class="fix">${s.fix}</div>` : nothing}
      ${help && s.command
        ? html`<div class="cmd"><code>${s.command}</code
            ><nsb-button size="sm" variant="ghost" @click=${() => void this.copy(s.command ?? "")}
              ><span slot="icon">${barIcon("copy")}</span>Copy</nsb-button
            ></div>`
        : nothing}
    </nsb-step>`;
  }

  render() {
    const c = this.checks;
    if (!c) return nothing;
    const failed = c.phase === "failed";
    return html`<div class="col" role="status" aria-live="polite">
      <header>
        <nsb-agent-icon class="logo" glow></nsb-agent-icon>
        <div>
          <h1>${startupTitle(c)}</h1>
          <div class="sub">${startupSubtitle(c)}</div>
        </div>
      </header>
      <div class="steps" role="list">${c.steps.map((s) => this.renderStep(s))}</div>
      <div class="foot">
        ${failed
          ? html`<nsb-button variant="filled" ?loading=${this.busy} ?disabled=${this.busy} @click=${() => this.emit("nsb-startup-retry")}>Check again</nsb-button>
              ${offersRepair(c) ? html`<nsb-button ?disabled=${this.busy} @click=${() => this.emit("nsb-startup-repair")}>Repair installation</nsb-button>` : nothing}
              <nsb-button @click=${() => this.emit("nsb-startup-quit")}>Quit</nsb-button>`
          : nothing}
        <span class="sp"></span>
        <nsb-button variant="ghost" class="details" aria-expanded=${this.details ? "true" : "false"} @click=${() => (this.details = !this.details)}
          >${this.details ? "Hide details" : "Show details"}</nsb-button
        >
      </div>
      ${this.details ? html`<pre role="log" aria-label="What was done">${c.log.length ? c.log.join("\n") : "Nothing done yet."}</pre>` : nothing}
    </div>`;
  }
}

customElements.define("nsb-startup", NsbStartup);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-startup": NsbStartup;
  }
}
