import { LitElement, css, html, nothing } from "lit";
import { live } from "lit/directives/live.js";
import "@nanosandbox/ui/checkbox";
import type { NsbCheckbox } from "@nanosandbox/ui/checkbox";
import "@nanosandbox/ui/icon-button";
import "@nanosandbox/ui/select";
import "@nanosandbox/ui/text-field";
import type { ValueDetail } from "@nanosandbox/ui/text-field";
import type { ExtraVolume } from "../ipc/bindings/ExtraVolume";
import { type VolumeChoice, addExtra, freeVolumes } from "../launch-volumes";
import { barIcon, barIconStyles } from "./icons";

const eventValue = (e: Event) => (e as CustomEvent<ValueDetail>).detail.value;

/**
 * Extra volumes of the launch form: each with its folder in the sandbox and whether it is only
 * read, and a list to add another one. Nothing is shown while there is none to add.
 *
 * Fires `nsb-extras` (detail: every {@link ExtraVolume} there is then).
 */
export class NsbLaunchVolumes extends LitElement {
  static properties = {
    volumes: { attribute: false },
    extras: { attribute: false },
    problems: { attribute: false },
    disabled: { type: Boolean }
  };

  /** The volumes that can be added. */
  volumes: readonly VolumeChoice[] = [];
  extras: readonly ExtraVolume[] = [];
  /** What is wrong with one, by its name. */
  problems: Readonly<Record<string, string>> = {};
  disabled = false;

  static styles = css`
    ${barIconStyles}
    :host {
      display: grid;
      grid-template-columns: minmax(0, 1fr);
      gap: 8px;
      font-size: var(--fs-sm);
    }
    :host([hidden]) {
      display: none;
    }
    .title {
      font-size: var(--fs-md);
      font-weight: 500;
    }
    .volume {
      display: grid;
      grid-template-columns: minmax(0, 1fr);
      gap: 8px;
      padding: 10px 12px;
      border: 1px solid var(--border);
      border-radius: var(--radius-md);
    }
    .name {
      display: flex;
      align-items: center;
      gap: 8px;
    }
    .name b {
      flex: 1;
      min-width: 0;
      overflow-wrap: anywhere;
      font-size: var(--fs-md);
      font-weight: 500;
    }
    nsb-text-field,
    nsb-select {
      width: 100%;
    }
    .help {
      margin: 0;
      color: var(--text-muted);
    }
  `;

  private send(extras: readonly ExtraVolume[]): void {
    this.dispatchEvent(new CustomEvent<readonly ExtraVolume[]>("nsb-extras", { detail: extras }));
  }

  private edit(name: string, part: Partial<ExtraVolume>): void {
    this.send(this.extras.map((e) => (e.name === name ? { ...e, ...part } : e)));
  }

  private renderOne(e: ExtraVolume, n: number) {
    const volume = this.volumes.find((v) => v.value === e.name);
    const label = volume?.label ?? e.name;
    const held = volume?.held ?? null;
    // An empty path isn't wrong yet: it only keeps Launch off.
    const error = e.path === "" ? "" : (this.problems[e.name] ?? "");
    const at = `Folder in the sandbox for ${label}`;
    return html`<div class="volume" role="group" aria-label=${label}>
      <div class="name"><b>${label}</b><nsb-icon-button size="sm" label=${`Remove ${label}`} title="Remove" ?disabled=${this.disabled} @click=${() => this.send(this.extras.filter((o) => o.name !== e.name))}>${barIcon("x")}</nsb-icon-button></div>
      <label @click=${() => this.renderRoot.querySelector<HTMLElement>(`#path-${n}`)?.focus()}>Folder in the sandbox</label>
      <!-- free text: the core checks it and answers in problems -->
      <nsb-text-field id=${`path-${n}`} mono label=${at} placeholder="/data" .value=${live(e.path)} .error=${error} ?disabled=${this.disabled} @input=${(ev: Event) => this.edit(e.name, { path: eventValue(ev).trim() })}></nsb-text-field>
      <nsb-checkbox .checked=${live(e.readonly)} ?disabled=${this.disabled || (held !== null && e.readonly)} @change=${(ev: Event) => this.edit(e.name, { readonly: (ev.currentTarget as NsbCheckbox).checked })}>Read only</nsb-checkbox>
      ${held ? html`<p class="help">${held}</p>` : nothing}
    </div>`;
  }

  render() {
    const free = freeVolumes(this.volumes, this.extras);
    if (this.extras.length === 0 && free.length === 0) return nothing;
    return html`<span class="title">Extra volumes</span>
      ${this.extras.map((e, n) => this.renderOne(e, n))}
      ${free.length > 0
        ? html`<nsb-select
            label="Extra volume"
            placeholder="Add a volume"
            .options=${free.map(({ value, label }) => ({ value, label }))}
            .value=${live("")}
            ?disabled=${this.disabled}
            @change=${(e: Event) => this.send(addExtra(this.extras, free.find((v) => v.value === eventValue(e))))}
          ></nsb-select>`
        : nothing}`;
  }
}

customElements.define("nsb-launch-volumes", NsbLaunchVolumes);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-launch-volumes": NsbLaunchVolumes;
  }
}
