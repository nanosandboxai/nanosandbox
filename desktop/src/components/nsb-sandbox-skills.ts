import { LitElement, css, html, nothing } from "lit";
import { endsWith, restartConfirm, restartEnds, snapshotLost } from "../sandboxes";
import { endsNote } from "./nsb-ends-note";
import { requestConfirm } from "./confirm-dialog";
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
import { sandboxSkillsApply, sandboxSkillsGet, sandboxSkillsSavePicks, skillsList } from "../ipc/skills";
import { SKILLS_CHANGED_EVENT, type SkillsChangedDetail } from "../skills-sync";
import type { EntryPicks } from "../ipc/bindings/EntryPicks";
import type { SandboxSkillsView } from "../ipc/bindings/SandboxSkillsView";
import type { SkillEntry } from "../ipc/bindings/SkillEntry";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/chip";
import "@nanosandbox/ui/disclosure";
import "@nanosandbox/ui/dialog";
import { noPending, type SectionPending } from "../panel-changes";
import { barIcon, barIconStyles, kitIcon } from "./icons";
import "./nsb-skill-picker";
import type { RecreatedDetail } from "./nsb-panel-env";

/** Who reported a notification from here. */
const SOURCE = "sandbox-skills";

/** Another copy applied or saved this sandbox's skills while ticks were staged here (they are dropped). */
export const CHANGED_ELSEWHERE = "Skills changed elsewhere — review again";

/** The restart dialog: the sandbox an Apply ran for and how many changes it wrote. */
interface Asking {
  sandbox: string;
  n: number;
}

/** A failed Apply's dialog: its sandbox, the error, the picks Recreate saves first and whether the app can recreate it. */
interface Failure {
  sandbox: string;
  error: string;
  picks: EntryPicks;
  canRecreate: boolean;
}

/**
 * One sandbox's skills (sketch 3f, 3g): the sandbox panel's section below
 * Changed files (`variant="panel"`) and the Sandboxes drawer's Skills tab
 * (`variant="drawer"`), around the shared picker (`nsb-skill-picker`).
 *
 * In the panel the picker lists only the sandbox's skills, each with a
 * remove button; in the drawer it is a checklist of the whole store.
 * Ticks and removes are staged, never saved by themselves: the bar
 * "N changes not applied" (also shown when a skill it uses changed in the
 * store since it was applied, `pending_changes`) has **Discard** (back to
 * the sandbox's picks) and **Apply** (`sandbox_skills_apply`: the skill
 * files are written into the sandbox now). Applied to a running sandbox,
 * a dialog asks "Restart <name> to load N skill changes?" — **Restart now**
 * runs the sandbox's restart (`sandbox_action` restart, as the panel's
 * More → Restart), **Later** leaves "Restart to load changes" with
 * **Restart** until it starts again. A stopped sandbox gets the
 * notification "Skills saved — loads on next start". A failed Apply opens
 * a dialog naming the error, with **Recreate** (the staged picks saved
 * first, `sandbox_skills_save_picks`, then `sandbox_recreate`; fires
 * `nsb-recreated`) or Cancel; a sandbox the app can't recreate
 * (`can_recreate` false: imported) gets Close and a hint to import its
 * sandbox.yml again instead; the ticks stay staged. Each dialog acts on
 * the sandbox its Apply ran for, and closes when the element shows
 * another sandbox.
 *
 * Copies stay in step: after an Apply or a picks save another copy of the
 * same sandbox (the panel and the drawer tab) reads it again and drops its
 * own staged ticks, saying "Skills changed elsewhere — review again"; a
 * store change (`SKILLS_CHANGED_EVENT` with no sandbox) reads it again and
 * keeps them; so does showing the view again (`active`).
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
    sharedBar: { type: Boolean, attribute: "shared-bar" },
    status: {},
    active: { type: Boolean },
    acting: { attribute: false },
    ends: { attribute: false },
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
  /** The sandbox panel draws one changes bar for Skills and MCP servers: no bar or restart dialog here; it reports `nsb-pending`. */
  sharedBar = false;
  status = "";
  /** The view holding it shows (false: hidden); shown again, it reads the sandbox again. */
  active = true;
  /** Why the sandbox can't be restarted or recreated now (the app acts on it), if it can't. */
  acting: string | null = null;
  /** Its row's `ends_with_run`: the files that go with its run, if any do. */
  ends: string | null = null;
  /** What the sandbox has (null until read). */
  view: SandboxSkillsView | null = null;
  /** The store's skills (the picker's rows). */
  skills: SkillEntry[] = [];
  /** The ticks shown: the sandbox's picks, or changes not applied yet. */
  staged: EntryPicks = NO_SKILL_PICKS;
  loadError: string | null = null;
  /** Apply or a restart runs. */
  busy = false;
  /** The restart dialog is open (for its sandbox). */
  asking: Asking | null = null;
  /** A failed Apply's dialog is open. */
  failure: Failure | null = null;
  /** Bumped by every read: an older answer is dropped. */
  private loadSeq = 0;
  /** The last `nsb-pending` sent (only a change is sent again). */
  private lastPending = "";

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
        border-radius: var(--radius-sm);
        background: rgba(var(--accent-rgb), 0.08);
        font-size: var(--fs-sm);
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
        font-size: var(--fs-sm);
        color: var(--text-muted);
        overflow-wrap: anywhere;
      }
      h4 {
        margin: 0;
        font-size: var(--fs-sm);
        font-weight: 600;
        color: var(--text-subtle);
      }
      .head {
        display: flex;
        align-items: center;
        gap: 8px;
        min-height: 26px;
      }
      .ro {
        display: flex;
        flex-direction: column;
      }
      .ro div {
        display: flex;
        align-items: center;
        gap: 8px;
        min-width: 0;
        padding: 5px 0;
        border-top: 1px solid var(--border-subtle);
        font: var(--fs-sm) var(--mono);
        color: var(--text-subtle);
      }
      .ro div:first-child {
        border-top: 0;
      }
      .ro .f {
        min-width: 0;
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
      }
      .error {
        margin-top: 8px;
        padding: 6px 10px;
        border-radius: var(--radius-sm);
        background: rgba(var(--err-rgb), 0.1);
        color: var(--err);
        font-size: var(--fs-sm);
        overflow-wrap: anywhere;
      }
    `
  ];

  private readonly onChanged = (e: Event) => this.changedElsewhere((e as CustomEvent<SkillsChangedDetail>).detail);

  connectedCallback(): void {
    super.connectedCallback();
    window.addEventListener(SKILLS_CHANGED_EVENT, this.onChanged);
    void this.load(true);
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    window.removeEventListener(SKILLS_CHANGED_EVENT, this.onChanged);
  }

  protected willUpdate(changed: Map<PropertyKey, unknown>): void {
    if (!this.hasUpdated || !this.isConnected) return;
    if (changed.has("sandbox")) {
      // A dialog belongs to the sandbox it was opened for.
      this.asking = null;
      this.failure = null;
      // An Apply or restart still running belongs to the sandbox it was for.
      this.busy = false;
      void this.load(true);
    } else if (changed.has("status") || (changed.has("active") && this.active && changed.get("active") === false)) {
      void this.load(false);
    }
  }

  /** Another copy changed this sandbox's skills, or the store changed. */
  private changedElsewhere(d: SkillsChangedDetail): void {
    if (d.origin === this || (d.sandbox !== null && d.sandbox !== this.sandbox)) return;
    if (d.sandbox === null) {
      void this.load(false);
      return;
    }
    const sandbox = this.sandbox;
    const had = this.view !== null && stagedChanges(this.skills, this.view.picks, this.staged) > 0;
    void this.load(true).then(() => {
      if (had && sandbox === this.sandbox) notify({ tone: "info", title: CHANGED_ELSEWHERE, detail: sandbox, source: SOURCE });
    });
  }

  /** Read the sandbox's skills and the store; `reset` (or nothing staged): its picks become the ticks. */
  async load(reset: boolean): Promise<void> {
    const sandbox = this.sandbox;
    if (!sandbox) return;
    const seq = ++this.loadSeq;
    try {
      const [view, skills] = await Promise.all([sandboxSkillsGet(sandbox), skillsList()]);
      if (sandbox !== this.sandbox || seq !== this.loadSeq) return;
      // Against the list just read: ticks staged for skills added meanwhile
      // (the Add sheet, whose store-change event may come first) are kept.
      const keep = !reset && this.view !== null && stagedChanges(skills, this.view.picks, this.staged) > 0;
      this.view = view;
      this.skills = skills;
      if (!keep) this.staged = view.picks;
      this.loadError = null;
    } catch (err) {
      if (sandbox === this.sandbox && seq === this.loadSeq) this.loadError = errorText(err);
    }
  }

  /** Back to the sandbox's picks (the bar's Discard). */
  discardStaged(): void {
    this.staged = this.view?.picks ?? NO_SKILL_PICKS;
  }

  /** What this section holds and has not applied (`nsb-pending` with `shared-bar`). */
  pending(): SectionPending {
    const view = this.view;
    if (!view || !view.managed || !view.supported) return { ...noPending("skills", this.sandbox), restartPending: view?.restart_pending ?? false, busy: this.busy };
    const bar = applyBar(view, this.skills, this.staged);
    return { kind: "skills", sandbox: this.sandbox, count: bar.count, staged: bar.staged, restartPending: view.restart_pending, busy: this.busy };
  }

  protected updated(): void {
    if (!this.sharedBar) return;
    const p = this.pending();
    const key = JSON.stringify(p);
    if (key === this.lastPending) return;
    this.lastPending = key;
    this.dispatchEvent(new CustomEvent<SectionPending>("nsb-pending", { detail: p, bubbles: true, composed: true }));
  }

  /**
   * Write the staged picks into the sandbox: what it applied (`n` changes,
   * whether the sandbox runs), or null when nothing was staged or it failed
   * (its dialog says why). No restart dialog: the caller decides.
   */
  async applyStaged(): Promise<{ sandbox: string; n: number; running: boolean } | null> {
    const view = this.view;
    if (!view || this.busy) return null;
    const sandbox = this.sandbox;
    const picks = this.staged;
    const n = applyBar(view, this.skills, picks).count;
    if (n === 0) return null;
    this.busy = true;
    try {
      const result = await sandboxSkillsApply(sandbox, picks, this);
      if (sandbox === this.sandbox) await this.load(true);
      return { sandbox, n, running: result.running };
    } catch (err) {
      if (sandbox === this.sandbox) this.failure = { sandbox, error: errorText(err), picks, canRecreate: view.can_recreate };
      else notifyError(`Could not apply the skills of ${sandbox}`, err, { source: SOURCE });
      return null;
    } finally {
      this.busy = false;
    }
  }

  /** Write the staged picks into the sandbox; a running one asks to restart. */
  async apply(): Promise<void> {
    const r = await this.applyStaged();
    if (!r) return;
    if (!r.running) notify({ tone: "success", title: SAVED_FOR_NEXT_START, detail: r.sandbox, source: SOURCE });
    else if (r.sandbox === this.sandbox) this.asking = { sandbox: r.sandbox, n: r.n };
    // The panel moved to another sandbox meanwhile: no dialog for one it no longer shows.
    else notify({ tone: "info", title: `Skills applied to ${r.sandbox}`, detail: RESTART_TO_LOAD, source: SOURCE });
  }

  /** `sandbox`'s restart (the panel's More → Restart); it loads the applied skills. */
  async restart(sandbox: string = this.sandbox): Promise<void> {
    this.busy = true;
    try {
      await sandboxAction(sandbox, "restart");
      notify({ tone: "info", title: `Restarting ${sandbox}`, source: SOURCE });
      if (sandbox === this.sandbox) await this.load(false);
    } catch (err) {
      notifyError(`Could not restart ${sandbox}`, err, { source: SOURCE });
    } finally {
      this.busy = false;
    }
  }

  /** The bar's Restart; a snapshot being taken is lost, so that is asked first. */
  private askRestart(): void {
    const sandbox = this.sandbox;
    const ask = restartConfirm(sandbox, { state: this.status, ends_with_run: this.ends }, () => this.restart(sandbox));
    if (ask) requestConfirm(this, ask);
    else void this.restart(sandbox);
  }

  private restartClosed(value: string): void {
    const asking = this.asking;
    this.asking = null;
    // Later, Esc or the scrim: it keeps running; the section says "Restart to load changes".
    if (asking && value === "restart") void this.restart(asking.sandbox);
  }

  private async failureClosed(value: string): Promise<void> {
    const failure = this.failure;
    this.failure = null;
    if (!failure || value !== "recreate") return;
    const sandbox = failure.sandbox;
    try {
      // The staged picks first: the recreate creates it with them.
      await sandboxSkillsSavePicks(sandbox, failure.picks, this);
      const paneId = await sandboxRecreate(sandbox);
      notify({ tone: "success", title: `Recreating ${sandbox}`, source: SOURCE });
      this.dispatchEvent(new CustomEvent<RecreatedDetail>("nsb-recreated", { detail: { sandbox, paneId }, bubbles: true, composed: true }));
    } catch (err) {
      notifyError(`Could not recreate ${sandbox}`, err, { source: SOURCE });
    }
  }

  private head() {
    return html`<div class="head"><h4>Skills</h4></div>`;
  }

  /** The panel's folding section (as the picker's) around read-only content or an error. */
  private section(n: number, content: unknown) {
    return this.variant === "panel"
      ? html`<nsb-disclosure quiet heading="Skills" .count=${n} persist="panel.skills">${kitIcon("book", "icon")}${content}</nsb-disclosure>`
      : html`${this.head()}${content}`;
  }

  private renderReadOnly(view: SandboxSkillsView) {
    return this.section(
      view.readonly_files.length,
      view.readonly_files.length === 0
        ? nothing
        : html`<div class="ro">
            ${view.readonly_files.map((f) => html`<div><span class="f">${f}</span><nsb-chip title=${SET_BY_SANDBOX_YML}>sandbox.yml</nsb-chip></div>`)}
          </div>`
    );
  }

  private renderDialogs() {
    const ends = endsWith({ ends_with_run: this.ends });
    // With the shared bar the panel owns the one restart dialog.
    const restart = this.sharedBar
      ? nothing
      : html`<nsb-dialog
        class="restart"
        heading=${this.asking === null ? "" : restartTitle(this.asking.sandbox, this.asking.n)}
        .open=${this.asking !== null}
        @close=${(e: CustomEvent<{ value: string }>) => e.target === e.currentTarget && this.restartClosed(e.detail.value)}
      >
        ${RESTART_BODY}${restartEnds(ends)}${snapshotLost({ state: this.status })} ${endsNote(ends)}
        <nsb-button slot="actions" data-close="later">Later</nsb-button>
        <nsb-button slot="actions" variant="filled" data-close="restart" ?disabled=${this.acting !== null} title=${this.acting ?? nothing}>Restart now</nsb-button>
      </nsb-dialog>`;
    return html`${restart}
      <nsb-dialog
        class="apply-error"
        heading="Could not apply the skills of ${this.failure?.sandbox ?? this.sandbox}"
        .open=${this.failure !== null}
        @close=${(e: CustomEvent<{ value: string }>) => e.target === e.currentTarget && void this.failureClosed(e.detail.value)}
      >
        ${this.failure?.canRecreate === false
          ? "The skills it had stay in force. The app can't recreate a sandbox it imported: to start it from clean files, import its sandbox.yml again."
          : "The skills it had stay in force. Recreate creates it again with the skills ticked here."}
        <div slot="body"><div class="error" role="alert">${this.failure?.error ?? ""}</div></div>
        ${this.failure?.canRecreate === false ? nothing : endsNote(ends)}
        ${this.failure?.canRecreate === false
          ? html`<nsb-button slot="actions" variant="filled" data-close="close">Close</nsb-button>`
          : html`<nsb-button slot="actions" data-close="cancel">Cancel</nsb-button>
              <nsb-button slot="actions" variant="filled" data-close="recreate" ?disabled=${this.acting !== null} title=${this.acting ?? nothing}>Recreate</nsb-button>`}
      </nsb-dialog>`;
  }

  render() {
    if (this.loadError) return this.section(0, html`<p class="note">${this.loadError}</p>`);
    const view = this.view;
    if (!view) return nothing;
    if (!view.managed) return this.renderReadOnly(view);
    const bar = applyBar(view, this.skills, this.staged);
    return html`<nsb-skill-picker
        sandbox=${this.sandbox}
        .skills=${this.skills}
        .yml=${view.readonly_files}
        .picks=${this.staged}
        variant=${this.variant === "panel" ? "panel" : "form"}
        .note=${view.supported ? "" : UNSUPPORTED_AGENT}
        ?disabled=${!view.supported || this.busy}
        ?pending=${bar.show && view.supported}
        @change=${(e: CustomEvent<EntryPicks>) => (this.staged = e.detail)}
        @nsb-skills-added=${() => void skillsList().then((s) => (this.skills = s), () => undefined)}
      ></nsb-skill-picker>
      ${this.sharedBar ? this.renderDialogs() : this.renderBars(view, bar)}`;
  }

  private renderBars(view: SandboxSkillsView, bar: ReturnType<typeof applyBar>) {
    return html`${view.restart_pending
        ? html`<div class="bar restart-line" role="status">
            ${barIcon("dot")}<span>${RESTART_TO_LOAD}</span>
            <nsb-button size="sm" variant="tonal" ?disabled=${this.busy || this.acting !== null} title=${this.acting ?? nothing} @click=${() => this.askRestart()}>Restart</nsb-button>
          </div>`
        : nothing}
      ${bar.show && view.supported
        ? html`<div class="bar unapplied" role="status">
            ${barIcon("dot")}<span>${unappliedText(bar.count)}</span>
            <nsb-button size="sm" variant="ghost" ?disabled=${bar.staged === 0 || this.busy} @click=${() => this.discardStaged()}>Discard</nsb-button>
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
