import { LitElement, css, html, nothing } from "lit";
import { notify } from "../notices";
import { errorText, notifyError } from "../errors";
import { boxSizing } from "../styles/shared";
import {
  NO_SKILL_PICKS,
  RESTART_BODY,
  RESTART_TO_LOAD,
  SAVED_FOR_NEXT_START,
  SET_BY_SANDBOX_YML,
  UNSUPPORTED_AGENT,
  applyBar,
  restartTitle,
  stagedChanges,
  unappliedText
} from "../skill-picks";
import { sandboxAction } from "../ipc/client";
import { sandboxRecreate } from "../ipc/env";
import { sandboxSkillsApply, sandboxSkillsGet, skillsList } from "../ipc/skills";
import type { EntryPicks } from "../ipc/bindings/EntryPicks";
import type { SandboxSkillsView } from "../ipc/bindings/SandboxSkillsView";
import type { SkillEntry } from "../ipc/bindings/SkillEntry";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/dialog";
import { barIcon, barIconStyles } from "./icons";
import "./nsb-skill-picker";
import type { RecreatedDetail } from "./nsb-panel-env";

/** Who reported a notification from here. */
const SOURCE = "sandbox-skills";

/**
 * One sandbox's skills (sketch 3f, 3g): the sandbox panel's section below
 * Changed files (`variant="panel"`) and the Sandboxes drawer's Skills tab
 * (`variant="drawer"`), around the shared picker (`nsb-skill-picker`).
 *
 * Ticks are staged, never saved by themselves: the bar
 * "N changes not applied" (also shown when a skill it uses changed in the
 * store since it was applied, `pending_changes`) has **Discard** (back to
 * the sandbox's picks) and **Apply** (`sandbox_skills_apply`: the skill
 * files are written into the sandbox now). Applied to a running sandbox,
 * a dialog asks "Restart <name> to load N skill changes?" — **Restart now**
 * runs the sandbox's restart (`sandbox_action` restart, as the panel's
 * More → Restart), **Later** leaves "Restart to load changes" with
 * **Restart** until it starts again. A stopped sandbox gets the
 * notification "Skills saved — loads on next start". A failed Apply opens
 * a dialog naming the error, with **Recreate** (`sandbox_recreate`, fires
 * `nsb-recreated`) or Cancel; the ticks stay staged.
 *
 * A sandbox the app did not create lists its skill files read-only ("Set
 * by sandbox.yml"); an agent with no skill files (the oh-my agents) says
 * "This agent can't use skills yet" and the boxes are off.
 *
 * `status`: any value that changes when the sandbox starts or stops (the
 * pane's status): the view is read again (its picks only if none are staged).
 */
export class NsbSandboxSkills extends LitElement {
  static properties = {
    sandbox: {},
    variant: {},
    status: {},
    view: { state: true },
    skills: { state: true },
    staged: { state: true },
    loadError: { state: true },
    busy: { state: true },
    asking: { state: true },
    failure: { state: true }
  };

  sandbox = "";
  variant: "panel" | "drawer" = "panel";
  status = "";
  /** What the sandbox has (null until read). */
  view: SandboxSkillsView | null = null;
  /** The store's skills (the picker's rows). */
  skills: SkillEntry[] = [];
  /** The ticks shown: the sandbox's picks, or changes not applied yet. */
  staged: EntryPicks = NO_SKILL_PICKS;
  loadError: string | null = null;
  /** Apply or a restart runs. */
  busy = false;
  /** The restart dialog is open: how many changes the Apply wrote. */
  asking: number | null = null;
  /** A failed Apply's error (its dialog is open). */
  failure: string | null = null;

  static styles = [
    boxSizing,
    barIconStyles,
    css`
      :host {
        display: flex;
        flex-direction: column;
        gap: 8px;
        min-width: 0;
      }
      .bar {
        display: flex;
        align-items: center;
        gap: 6px;
        padding: 6px 6px 6px 10px;
        border-radius: 6px;
        background: rgba(var(--accent-rgb), 0.08);
        font-size: 12px;
        color: var(--text-subtle);
      }
      .bar span {
        flex: 1;
        min-width: 0;
      }
      .bar svg {
        color: var(--accent);
      }
      .note {
        margin: 0;
        font-size: 12px;
        color: var(--text-muted);
        overflow-wrap: anywhere;
      }
      h4 {
        margin: 0;
        font-size: 12px;
        font-weight: 600;
        color: var(--text-subtle);
      }
      .cap {
        font-size: 10.5px;
        text-transform: uppercase;
        letter-spacing: 0.08em;
        color: var(--text-muted);
        font-weight: 600;
      }
      .head {
        display: flex;
        align-items: center;
        gap: 8px;
        min-height: 26px;
      }
      .head .n {
        font: 11px var(--mono);
        color: var(--text-muted);
      }
      .ro {
        display: flex;
        flex-direction: column;
      }
      .ro div {
        padding: 5px 0;
        border-top: 1px solid var(--border-subtle);
        font: 12px var(--mono);
        color: var(--text-subtle);
      }
      .ro div:first-child {
        border-top: 0;
      }
      .error {
        margin-top: 8px;
        padding: 6px 10px;
        border-radius: 6px;
        background: rgba(var(--err-rgb), 0.1);
        color: var(--err);
        font-size: 12px;
        overflow-wrap: anywhere;
      }
    `
  ];

  connectedCallback(): void {
    super.connectedCallback();
    void this.load(true);
  }

  protected willUpdate(changed: Map<PropertyKey, unknown>): void {
    if (!this.hasUpdated || !this.isConnected) return;
    if (changed.has("sandbox")) void this.load(true);
    else if (changed.has("status")) void this.load(false);
  }

  /** Read the sandbox's skills and the store; `reset` (or nothing staged): its picks become the ticks. */
  async load(reset: boolean): Promise<void> {
    const sandbox = this.sandbox;
    if (!sandbox) return;
    try {
      const [view, skills] = await Promise.all([sandboxSkillsGet(sandbox), skillsList()]);
      if (sandbox !== this.sandbox) return;
      const keep = !reset && this.view !== null && stagedChanges(this.skills, this.view.picks, this.staged) > 0;
      this.view = view;
      this.skills = skills;
      if (!keep) this.staged = view.picks;
      this.loadError = null;
    } catch (err) {
      if (sandbox === this.sandbox) this.loadError = errorText(err);
    }
  }

  private discard(): void {
    this.staged = this.view?.picks ?? NO_SKILL_PICKS;
  }

  /** Write the staged picks into the sandbox; a running one asks to restart. */
  async apply(): Promise<void> {
    const view = this.view;
    if (!view || this.busy) return;
    const sandbox = this.sandbox;
    const n = applyBar(view, this.skills, this.staged).count;
    this.busy = true;
    try {
      const result = await sandboxSkillsApply(sandbox, this.staged);
      await this.load(true);
      if (result.running) this.asking = n;
      else notify({ tone: "success", title: SAVED_FOR_NEXT_START, detail: sandbox, source: SOURCE });
    } catch (err) {
      this.failure = errorText(err);
    } finally {
      this.busy = false;
    }
  }

  /** The sandbox's restart (the panel's More → Restart); it loads the applied skills. */
  async restart(): Promise<void> {
    const sandbox = this.sandbox;
    this.busy = true;
    try {
      await sandboxAction(sandbox, "restart");
      notify({ tone: "info", title: `Restarting ${sandbox}`, source: SOURCE });
      await this.load(false);
    } catch (err) {
      notifyError(`Could not restart ${sandbox}`, err, { source: SOURCE });
    } finally {
      this.busy = false;
    }
  }

  private restartClosed(value: string): void {
    this.asking = null;
    // Later, Esc or the scrim: it keeps running; the section says "Restart to load changes".
    if (value === "restart") void this.restart();
  }

  private async failureClosed(value: string): Promise<void> {
    this.failure = null;
    if (value !== "recreate") return;
    const sandbox = this.sandbox;
    try {
      const paneId = await sandboxRecreate(sandbox);
      notify({ tone: "success", title: `Recreating ${sandbox}`, source: SOURCE });
      this.dispatchEvent(new CustomEvent<RecreatedDetail>("nsb-recreated", { detail: { sandbox, paneId }, bubbles: true, composed: true }));
    } catch (err) {
      notifyError(`Could not recreate ${sandbox}`, err, { source: SOURCE });
    }
  }

  private head(n: number) {
    return this.variant === "panel" ? html`<div class="head"><span class="cap">Skills</span><span class="n">${n}</span></div>` : html`<div class="head"><h4>Skills</h4></div>`;
  }

  private renderReadOnly(view: SandboxSkillsView) {
    return html`${this.head(view.readonly_files.length)}
      ${view.readonly_files.length === 0 ? html`<p class="note">No skill files.</p>` : html`<div class="ro">${view.readonly_files.map((f) => html`<div>${f}</div>`)}</div>`}
      <p class="note" role="note">${SET_BY_SANDBOX_YML}</p>`;
  }

  private renderDialogs() {
    return html`<nsb-dialog
        class="restart"
        heading=${this.asking === null ? "" : restartTitle(this.sandbox, this.asking)}
        .open=${this.asking !== null}
        @close=${(e: CustomEvent<{ value: string }>) => e.target === e.currentTarget && this.restartClosed(e.detail.value)}
      >
        ${RESTART_BODY}
        <nsb-button slot="actions" data-close="later">Later</nsb-button>
        <nsb-button slot="actions" variant="filled" data-close="restart">Restart now</nsb-button>
      </nsb-dialog>
      <nsb-dialog
        class="apply-error"
        heading="Could not apply the skills of ${this.sandbox}"
        .open=${this.failure !== null}
        @close=${(e: CustomEvent<{ value: string }>) => e.target === e.currentTarget && void this.failureClosed(e.detail.value)}
      >
        The skills it had stay in force. Recreate it to write its skill files again.
        <div slot="body"><div class="error" role="alert">${this.failure ?? ""}</div></div>
        <nsb-button slot="actions" data-close="cancel">Cancel</nsb-button>
        <nsb-button slot="actions" variant="filled" data-close="recreate">Recreate</nsb-button>
      </nsb-dialog>`;
  }

  render() {
    if (this.loadError) return html`${this.head(0)}<p class="note">${this.loadError}</p>`;
    const view = this.view;
    if (!view) return nothing;
    if (!view.managed) return this.renderReadOnly(view);
    const bar = applyBar(view, this.skills, this.staged);
    return html`<nsb-skill-picker
        .skills=${this.skills}
        .picks=${this.staged}
        variant=${this.variant === "panel" ? "panel" : "form"}
        .note=${view.supported ? "" : UNSUPPORTED_AGENT}
        ?disabled=${!view.supported || this.busy}
        @change=${(e: CustomEvent<EntryPicks>) => (this.staged = e.detail)}
        @nsb-skills-added=${() => void skillsList().then((s) => (this.skills = s), () => undefined)}
      ></nsb-skill-picker>
      ${view.restart_pending
        ? html`<div class="bar restart-line" role="status">
            ${barIcon("dot")}<span>${RESTART_TO_LOAD}</span>
            <nsb-button size="sm" variant="tonal" ?disabled=${this.busy} @click=${() => void this.restart()}>Restart</nsb-button>
          </div>`
        : nothing}
      ${bar.show && view.supported
        ? html`<div class="bar unapplied" role="status">
            ${barIcon("dot")}<span>${unappliedText(bar.count)}</span>
            <nsb-button size="sm" variant="ghost" ?disabled=${bar.staged === 0 || this.busy} @click=${() => this.discard()}>Discard</nsb-button>
            <nsb-button size="sm" variant="filled" ?loading=${this.busy} ?disabled=${this.busy} @click=${() => void this.apply()}>Apply</nsb-button>
          </div>`
        : nothing}
      ${this.renderDialogs()}`;
  }
}

customElements.define("nsb-sandbox-skills", NsbSandboxSkills);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-sandbox-skills": NsbSandboxSkills;
  }
}
