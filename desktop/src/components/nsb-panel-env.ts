import { LitElement, css, html, nothing } from "lit";
import { notify } from "../notices";
import { notifyError } from "../errors";
import { boxSizing } from "../styles/shared";
import type { SandboxRow } from "../ipc/bindings/SandboxRow";
import { endsWith, snapshotLost } from "../sandboxes";
import { endsNote } from "./nsb-ends-note";
import { APPLIES_ON_RECREATE, NOT_CREATED_IN_APP, RECREATE_TITLE, recreateBody, recreateLabel } from "../env-vars";
import { NO_PICKS } from "../entry-picks";
import type { EntryPicks } from "../ipc/bindings/EntryPicks";
import type { SandboxEnv } from "../ipc/bindings/SandboxEnv";
import { sandboxEnvFileSet, sandboxPicksSet, sandboxRecreate } from "../ipc/env";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/chip";
import "@nanosandbox/ui/dialog";
import "./nsb-entry-picker";
import { pickEnvFile } from "./nsb-env-editor";
import { barIcon, barIconStyles } from "./icons";

/** Detail of `nsb-env-changed`: the sandbox's environment after a save. */
export type EnvChangedDetail = SandboxEnv;

/** Detail of `nsb-recreated`: the pane the sandbox was created again in. */
export interface RecreatedDetail {
  sandbox: string;
  paneId: number;
}

/** What the sheet says when an entry the sandbox uses was edited after it started. */
export const CHANGED_SINCE_START = "An entry it uses was edited after it started.";

/**
 * The sandbox panel's Env sheet content (sketch 1d): the sandbox picker
 * (`nsb-entry-picker`) on one sandbox's choices. A tick is saved at once
 * (`sandbox_picks_set`; Rust answers the sandbox's environment, which
 * replaces the rows) and applies when the sandbox is recreated: the sheet
 * then says "Saved. Applies when you recreate the sandbox." with **Apply
 * and recreate** (`sandbox_recreate`, asked first; off with the reason
 * under it when it can't run). "Changed since start" shows when an entry it
 * uses was edited after it started. Load .env file / Remove set or clear
 * the sandbox's env file. Fires `nsb-env-changed` (detail: the new
 * SandboxEnv) after every save and `nsb-recreated` after a recreate; a
 * failed save is a notification and the ticks go back. A sandbox the app
 * did not create (`managed: false`) shows a note instead of the picker.
 */
export class NsbPanelEnv extends LitElement {
  static properties = {
    sandbox: {},
    env: { attribute: false },
    store: {},
    acting: { attribute: false },
    picks: { state: true },
    row: { attribute: false },
    askingRecreate: { state: true }
  };

  sandbox = "";
  env: SandboxEnv | null = null;
  /** Where secret values go ("encrypted secret store"). */
  store = "encrypted secret store";
  /** Why the sandbox can't be recreated now (the app acts on it), if it can't. */
  acting: string | null = null;
  /** The sandbox's row, once listed. */
  row: SandboxRow | null = null;
  /** The picks shown: the sandbox's, or a change still being saved. */
  picks: EntryPicks = { picked: [], excluded: [] };
  askingRecreate = false;
  /** Saves run one after another, in the order they were made. */
  private saving: Promise<unknown> = Promise.resolve();
  /** Saves not answered yet: until the last one is, the rows Rust sends don't move the ticks. */
  private unsaved = 0;

  static styles = [
    boxSizing,
    barIconStyles,
    css`
      :host {
        display: flex;
        flex-direction: column;
        gap: 10px;
      }
      .pending {
        display: flex;
        align-items: center;
        gap: 6px;
        padding: 6px 6px 6px 10px;
        border-radius: var(--radius-sm);
        background: rgba(var(--accent-rgb), 0.08);
        font-size: var(--fs-sm);
        color: var(--text-subtle);
      }
      .pending span {
        flex: 1;
      }
      .pending svg {
        color: var(--accent);
      }
      /* Why Apply and recreate is off: shown, since a disabled button's tooltip may never appear. */
      .blocked {
        margin-top: -6px;
        padding: 0 10px;
        font-size: var(--fs-sm);
        color: var(--text-muted);
      }
      .own {
        margin: 0;
        overflow-wrap: anywhere;
      }
      .own,
      .unmanaged {
        font-size: var(--fs-sm);
        color: var(--text-muted);
      }
      .changed {
        display: flex;
        align-items: center;
        gap: 8px;
        font-size: var(--fs-sm);
        color: var(--text-muted);
      }
    `
  ];

  protected willUpdate(changed: Map<PropertyKey, unknown>): void {
    // Its saved picks, never rebuilt from the rows: a pick of an entry that became a default later stays a pick.
    if (changed.has("env") && this.unsaved === 0) this.picks = this.env?.picks ?? NO_PICKS;
  }

  private changed(env: SandboxEnv): void {
    this.env = env;
    this.dispatchEvent(new CustomEvent<EnvChangedDetail>("nsb-env-changed", { detail: env, bubbles: true, composed: true }));
  }

  /** A tick: shown at once, saved in order; a refusal puts the sandbox's own picks back. */
  private onPicks(picks: EntryPicks): void {
    const sandbox = this.sandbox;
    this.picks = picks;
    this.unsaved++;
    this.saving = this.saving.then(async () => {
      let env: SandboxEnv | null = null;
      try {
        env = await sandboxPicksSet(sandbox, picks);
      } catch (err) {
        notifyError(`Could not save the environment of ${sandbox}`, err, { source: "sandbox-panel" });
      }
      this.unsaved--;
      if (sandbox !== this.sandbox) return;
      if (env) this.changed(env);
      // A refusal puts back what the sandbox has saved.
      else if (this.unsaved === 0) this.picks = this.env?.picks ?? NO_PICKS;
    });
  }

  private async onLoadFile(): Promise<void> {
    const sandbox = this.sandbox;
    try {
      const path = await pickEnvFile("Load .env file");
      if (!path) return;
      this.changed(await sandboxEnvFileSet(sandbox, path));
      notify({ tone: "success", title: `Env file set for ${sandbox}`, source: "sandbox-panel" });
    } catch (err) {
      notifyError("Could not set the env file", err, { source: "sandbox-panel" });
    }
  }

  private async onFileClear(): Promise<void> {
    const sandbox = this.sandbox;
    try {
      this.changed(await sandboxEnvFileSet(sandbox, null));
      notify({ tone: "success", title: `Env file removed from ${sandbox}`, source: "sandbox-panel" });
    } catch (err) {
      notifyError("Could not remove the env file", err, { source: "sandbox-panel" });
    }
  }

  private async recreateClosed(value: string): Promise<void> {
    this.askingRecreate = false;
    if (value !== "confirm") return;
    const sandbox = this.sandbox;
    try {
      const paneId = await sandboxRecreate(sandbox, this.env?.recreate_keeps?.loses ?? null);
      notify({ tone: "success", title: `Recreating ${sandbox} with its variables`, source: "sandbox-panel" });
      this.dispatchEvent(new CustomEvent<RecreatedDetail>("nsb-recreated", { detail: { sandbox, paneId }, bubbles: true, composed: true }));
    } catch (err) {
      notifyError(`Could not recreate ${sandbox}`, err, { source: "sandbox-panel" });
    }
  }

  private renderRecreate(env: SandboxEnv) {
    const blocked = env.recreate_blocked ?? this.acting ?? "";
    return html`<nsb-button size="sm" variant="tonal" ?disabled=${blocked !== ""} title=${blocked || nothing} @click=${() => (this.askingRecreate = true)}>Apply and recreate</nsb-button>`;
  }

  render() {
    const env = this.env;
    if (!env) return nothing;
    if (!env.managed) return html`<div class="unmanaged" role="note">${NOT_CREATED_IN_APP}</div>`;
    const blocked = env.recreate_blocked ?? "";
    return html`${env.pending
        ? html`<div class="pending" role="status">${barIcon("dot", "i")}<span>${APPLIES_ON_RECREATE}</span>${this.renderRecreate(env)}</div>
            ${blocked ? html`<div class="blocked">${blocked}</div>` : nothing}`
        : nothing}
      ${env.changed_since_start
        ? html`<div class="changed" role="status">
            <nsb-chip tone="warn">Changed since start</nsb-chip><span>${CHANGED_SINCE_START}</span>${env.pending ? nothing : this.renderRecreate(env)}
          </div>`
        : nothing}
      <nsb-entry-picker
        .rows=${env.entries}
        .picks=${this.picks}
        .envFile=${env.env_file}
        .envFileError=${env.env_file_error}
        .store=${this.store}
        @change=${(e: CustomEvent<EntryPicks>) => this.onPicks(e.detail)}
        @nsb-env-load-file=${() => void this.onLoadFile()}
        @nsb-env-file-clear=${() => void this.onFileClear()}
      ></nsb-entry-picker>
      ${env.own.length > 0 ? html`<p class="own">Only for this sandbox: ${env.own.join(", ")}</p>` : nothing}
      <nsb-dialog class="recreate" heading=${RECREATE_TITLE} .open=${this.askingRecreate} @close=${(e: CustomEvent<{ value: string }>) => void this.recreateClosed(e.detail.value)}>
        ${recreateBody(env.recreate_keeps, true)}${snapshotLost(this.row)} ${endsNote(endsWith(this.row))}
        <nsb-button slot="actions" data-close="cancel">Cancel</nsb-button>
        <nsb-button slot="actions" variant="filled" data-close="confirm" ?disabled=${this.acting !== null} title=${this.acting ?? nothing}>${recreateLabel(env.recreate_keeps, "Apply and recreate")}</nsb-button>
      </nsb-dialog>`;
  }
}

customElements.define("nsb-panel-env", NsbPanelEnv);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-panel-env": NsbPanelEnv;
  }
}
