import { LitElement, css, html, nothing } from "lit";
import { live } from "lit/directives/live.js";
import { notifyError } from "../errors";
import { notify } from "../notices";
import { openUrl } from "@tauri-apps/plugin-opener";
import { boxSizing } from "../styles/shared";
import type { SettingsSnapshot } from "../ipc/bindings/SettingsSnapshot";
import type { UpdateInfo } from "../ipc/bindings/UpdateInfo";
import { addonTrial } from "../ipc/client";
import { patchSettings } from "../settings";
import { checkForUpdates, checkedText, onUpdateInfo, restartToUpdate, updateInfo, updateRow } from "../updates";
import { barIcon, barIconStyles } from "./icons";
import { cardHeading, cardHit, findRow } from "./settings-row";
import { settingsStyles } from "./settings.styles";
import "./nsb-agent-icon";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/progress";
import "@nanosandbox/ui/switch";
import type { NsbSwitch } from "@nanosandbox/ui/switch";

/**
 * Settings → About: logo, the Updates card (sketch 7d / 7e: the update's
 * state with Restart to update, Check now, the automatic-check and
 * install-on-quit switches, or the install command for an install that
 * can't update itself), versions, licence and links (opened in the browser).
 */
export class NsbSettingsAbout extends LitElement {
  static properties = {
    query: {},
    snap: { attribute: false },
    info: { state: true },
    trial: { state: true },
    now: { state: true }
  };

  query = "";
  snap: SettingsSnapshot | null = null;
  info: UpdateInfo | null = updateInfo();
  /** A trial build (docs/desktop-addons.md). */
  trial = false;
  now = Date.now();
  private unsubscribe: (() => void) | null = null;
  private timer: ReturnType<typeof setInterval> | null = null;

  static styles = [
    boxSizing,
    settingsStyles,
    barIconStyles,
    css`
      .brand {
        display: flex;
        gap: 14px;
        align-items: center;
      }
      .brand .logo {
        --agent-icon: 44px;
      }
      .brand .name {
        font-size: var(--fs-lg);
        font-weight: 600;
      }
      .brand .muted {
        font-size: var(--fs-sm);
      }
      .warn {
        color: var(--warn);
      }
      .cmd {
        margin: 0 0 8px;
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
      nsb-progress.bar {
        width: var(--nsb-control-width, 280px);
      }
    `
  ];

  connectedCallback(): void {
    super.connectedCallback();
    this.info = updateInfo();
    // (Only a note: without an answer it is left out.)
    addonTrial().then(
      (trial) => (this.trial = trial),
      () => {}
    );
    this.unsubscribe = onUpdateInfo((info) => (this.info = info));
    // "Checked 2m ago" moves on while the page is open.
    this.timer = setInterval(() => (this.now = Date.now()), 30_000);
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    this.unsubscribe?.();
    this.unsubscribe = null;
    if (this.timer) clearInterval(this.timer);
    this.timer = null;
  }

  private async open(url: string): Promise<void> {
    try {
      await openUrl(url);
    } catch (err) {
      notifyError(`Could not open ${url}`, err, { source: "settings" });
    }
  }

  private link(url: string, text?: string) {
    return html`<a href=${url} @click=${(e: Event) => {
      e.preventDefault();
      void this.open(url);
    }}>${text ?? url.replace(/^https:\/\//, "")}</a>`;
  }

  private async copy(command: string): Promise<void> {
    try {
      await navigator.clipboard.writeText(command);
      notify({ tone: "success", title: "Command copied", source: "updates" });
    } catch (err) {
      notifyError("Could not copy the command", err, { source: "updates" });
    }
  }

  /** A switch of the Updates card (instant; only a failure is notified). */
  private async toggle(key: "auto_check" | "install_on_quit", e: Event): Promise<void> {
    const sw = e.currentTarget as NsbSwitch;
    const on = sw.checked;
    try {
      await patchSettings({ updates: { [key]: on } });
      if (this.info) this.info = { ...this.info, [key]: on };
    } catch (err) {
      notifyError("Could not change the update setting", err, { source: "updates" });
      sw.checked = !on;
    }
  }

  private renderUpdates() {
    const info = this.info;
    if (!info) return nothing;
    const q = this.query;
    const row = updateRow(info, this.now);
    const help = html`<span class=${row.warn ? "warn" : ""}>${row.help}</span>${row.notes
        ? html` ${this.link(row.notes, "What’s new")}`
        : nothing}`;
    const control =
      row.control === "restart"
        ? html`<nsb-button variant="filled" label="Restart to update" @click=${() => void restartToUpdate()}>Restart to update</nsb-button>`
        : row.control === "check"
          ? html`<nsb-button label="Check now" @click=${() => void checkForUpdates()}>Check now</nsb-button>`
          : row.control === "progress"
            ? html`<nsb-progress
                class="bar"
                label=${row.status}
                .value=${row.progress?.total ? row.progress.done : undefined}
                .max=${row.progress?.total ?? 100}
              ></nsb-progress>`
            : html`<span></span>`;
    const off = info.phase.kind === "off";
    // Check now sits on the status row when it can; else on Last checked.
    const lastChecked = !off && row.control !== "check";
    return html`<nsb-card role="region" aria-label="Updates" heading="Updates" class=${cardHit("about", "Updates", q)} data-setting="Updates">
      ${cardHeading("about", "Updates", q)}
      <nsb-row data-setting="Update status" label=${row.status}><span slot="help">${help}</span>${control}</nsb-row>
      ${row.command
        ? html`<div class="cmd"><code>${row.command}</code
            ><nsb-button size="sm" variant="ghost" @click=${() => void this.copy(row.command ?? "")}
              ><span slot="icon">${barIcon("copy")}</span>Copy</nsb-button
            ></div>`
        : nothing}
      ${off
        ? nothing
        : findRow(
            "about",
            "Check for updates automatically",
            q,
            html`<nsb-switch .checked=${live(info.auto_check)} @change=${(e: Event) => void this.toggle("auto_check", e)}></nsb-switch>`,
            "At launch and every 12 hours"
          )}
      ${off || info.install !== "in_app"
        ? nothing
        : findRow(
            "about",
            "Install when I quit",
            q,
            html`<nsb-switch .checked=${live(info.install_on_quit)} @change=${(e: Event) => void this.toggle("install_on_quit", e)}></nsb-switch>`,
            "A downloaded update is installed when the app quits, so the next start runs it"
          )}
      ${lastChecked
        ? findRow("about", "Last checked", q, html`<nsb-button label="Check now" @click=${() => void checkForUpdates()}>Check now</nsb-button>`, checkedText(info, this.now).replace(/^Checked /, ""))
        : nothing}
    </nsb-card>`;
  }

  render() {
    const s = this.snap;
    const q = this.query;
    const rt = s?.runtime ?? null;
    return html`<nsb-section heading="About" sub="Nanosandbox runs AI coding agents in hardware-isolated microVMs.">
      <nsb-card role="region" aria-label="Nanosandbox">
        <div class="brand">
          <nsb-agent-icon class="logo" glow></nsb-agent-icon>
          <div><div class="name">Nanosandbox</div><div class="muted">${s ? `Version ${s.app_version}` : ""}${this.trial ? " · Trial build, takes test add-ons" : ""}</div></div>
        </div>
      </nsb-card>
      ${this.renderUpdates()}
      ${s
        ? html`<nsb-card role="region" aria-label="About">
            ${findRow("about", "App version", q, html`<span>${s.app_version}</span>`)}
            ${findRow("about", "Runtime version", q, html`<span>${rt ? `${rt.runtime_version} · protocol ${rt.protocol_version}` : `— (${s.runtime_error?.message ?? "no runtime"})`}</span>`)}
            ${findRow("about", "Licence", q, html`<span>${s.license}</span>`)}
            ${findRow("about", "Repository", q, this.link(s.repository))}
            ${findRow("about", "Docs", q, this.link(s.docs))}
          </nsb-card>`
        : nothing}
    </nsb-section>`;
  }
}

customElements.define("nsb-settings-about", NsbSettingsAbout);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-settings-about": NsbSettingsAbout;
  }
}
