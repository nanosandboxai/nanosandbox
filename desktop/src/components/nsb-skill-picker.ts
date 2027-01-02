import { LitElement, css, html, nothing } from "lit";
import { boxSizing } from "../styles/shared";
import { NO_SKILL_PICKS, SET_BY_SANDBOX_YML, SKILL_NAME_TAKEN, effectiveSkillIds, tickSkill } from "../skill-picks";
import type { EntryPicks } from "../ipc/bindings/EntryPicks";
import type { SkillEntry } from "../ipc/bindings/SkillEntry";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/chip";
import "@nanosandbox/ui/icon-button";
import "./nsb-skill-add-sheet";
import type { NsbSkillAddSheet, SkillsAddedDetail } from "./nsb-skill-add-sheet";
import { barIcon, barIconStyles } from "./icons";
import { PANEL_SECTIONS } from "../panel-sections";
import { chooseButton, panelSection } from "./panel-parts";
import { rowWarning, rowWarningStyles } from "./row-warning";

/**
 * The skills of one sandbox (sketch 3f): the Skills section of its panel, in
 * the Workspace and on the Sandboxes page.
 *
 * It lists only the skills the sandbox has (`picks`, staged ones included),
 * each with a remove button ("Remove from <sandbox>") at the row's right end:
 * removing stages an un-pick (a default is excluded, a pick dropped;
 * `skill-picks.ts` `tickSkill`, the mirror of the Rust
 * `skill_store::effective`), so the row goes until Discard brings it back.
 *
 * **Choose** opens the Add skills sheet in sandbox mode (adds to the store if
 * needed; the skills the sandbox has say "In this sandbox"; on Installed when
 * the store has a skill the sandbox does not) and picks what it added.
 *
 * The sandbox's own skill files (`yml`: from its sandbox.yml, the TUI or the
 * CLI) follow as rows with a `sandbox.yml` chip and no remove button.
 *
 * Properties: `skills: SkillEntry[]`, `picks: EntryPicks`, `yml: string[]`,
 * `sandbox` (the remove buttons' tooltip), `disabled` (remove and Choose
 * off), `note` (shown above the rows, e.g. an agent that can't use skills),
 * `pending` (the header's dot).
 *
 * Events: `change` (detail: the new {@link EntryPicks}; the host sets
 * `picks`), and the sheet's `nsb-skills-added` (bubbling, composed: the
 * host may read the store again).
 */
export class NsbSkillPicker extends LitElement {
  static properties = {
    skills: { attribute: false },
    picks: { attribute: false },
    disabled: { type: Boolean },
    note: {},
    pending: { type: Boolean },
    yml: { attribute: false },
    sandbox: {}
  };

  skills: SkillEntry[] = [];
  picks: EntryPicks = NO_SKILL_PICKS;
  disabled = false;
  note = "";
  /** The panel section holds changes not applied: a dot on its folded or open header. */
  pending = false;
  /** The sandbox's own skill files (names), shown read-only with a sandbox.yml chip. */
  yml: string[] = [];
  /** The sandbox's name (the panel's remove buttons say "Remove from <sandbox>"); "" when it has none yet. */
  sandbox = "";

  static styles = [
    boxSizing,
    barIconStyles,
    rowWarningStyles,
    css`
      :host {
        display: block;
        min-width: 0;
        font-size: var(--fs-sm);
      }
      .list {
        display: flex;
        flex-direction: column;
      }
      .it {
        display: flex;
        align-items: center;
        gap: 8px;
        min-width: 0;
        padding: 6px 0;
        border-top: 1px solid var(--border-subtle);
      }
      .it:first-child {
        border-top: 0;
      }
      .lab {
        flex: 1;
        min-width: 0;
        display: flex;
        flex-direction: column;
        gap: 2px;
      }
      .panel .lab {
        flex-direction: row;
        align-items: center;
        gap: 8px;
      }
      .head {
        display: inline-flex;
        align-items: center;
        gap: 6px;
        flex: none;
        min-width: 0;
      }
      .nm {
        display: inline-flex;
        align-items: center;
        gap: 4px;
        flex: none;
        font: var(--fs-sm) var(--mono);
        color: var(--text);
        white-space: nowrap;
      }
      .note,
      .empty {
        padding: 6px 0;
        font-size: var(--fs-sm);
        color: var(--text-muted);
      }
      /* The panel's remove button: the row's right end. */
      .rm {
        flex: none;
        margin-left: auto;
      }
    `
  ];

  private emit(picks: EntryPicks): void {
    this.dispatchEvent(new CustomEvent<EntryPicks>("change", { detail: picks }));
  }

  private toggle(id: string, on: boolean, skills: readonly SkillEntry[] = this.skills): void {
    this.picks = tickSkill(skills, this.picks, id, on);
    this.emit(this.picks);
  }

  private async openAdd(): Promise<void> {
    await this.updateComplete;
    const used = effectiveSkillIds(this.skills, this.picks);
    // The panel lists only what the sandbox has: open where the rest of the store is.
    const tab = this.skills.some((s) => !used.has(s.id)) ? "installed" : "catalog";
    await this.renderRoot.querySelector<NsbSkillAddSheet>("nsb-skill-add-sheet")?.show(tab);
  }


  /**
   * The panel's remove: stage the un-pick, then move focus to the next
   * row's remove button, else the previous row's, else Choose (the row and its
   * button are gone, so focus would fall to the page).
   */
  private async removeRow(id: string, ids: readonly string[]): Promise<void> {
    const i = ids.indexOf(id);
    const next = ids[i + 1] ?? ids[i - 1];
    this.toggle(id, false);
    await this.updateComplete;
    const target = next === undefined ? null : this.renderRoot.querySelector<HTMLElement>(`.it[data-id="${next}"] nsb-icon-button.rm`);
    (target ?? this.renderRoot.querySelector<HTMLElement>("nsb-button.choose"))?.focus();
  }

  /** The panel's rows (ids), in order. */
  private listedIds(): string[] {
    const used = effectiveSkillIds(this.skills, this.picks);
    return this.skills.filter((s) => used.has(s.id)).map((s) => s.id);
  }

  /** The sheet added (or found) skills: list them and tick each for this sandbox. */
  private onAdded(e: CustomEvent<SkillsAddedDetail>): void {
    const known = new Set(this.skills.map((s) => s.id));
    const skills = [...this.skills.map((s) => e.detail.entries.find((x) => x.id === s.id) ?? s), ...e.detail.entries.filter((x) => !known.has(x.id))];
    this.skills = skills;
    let picks = this.picks;
    for (const entry of e.detail.entries) picks = tickSkill(skills, picks, entry.id, true);
    this.picks = picks;
    this.emit(picks);
  }

  private taken(s: SkillEntry): boolean {
    return this.yml.some((f) => f === s.name || f === `nanosb-${s.name}.mdc`);
  }

  private renderYml(name: string) {
    return html`<div class="it yml" data-yml=${name}>
      <div class="lab">
        <span class="nm">${name}<nsb-chip title=${SET_BY_SANDBOX_YML}>sandbox.yml</nsb-chip></span>
      </div>
    </div>`;
  }

  private renderRow(s: SkillEntry) {
    const taken = this.taken(s);
    return html`<div class="it ${taken ? "dis" : ""}" data-id=${s.id}>
      <div class="lab">
        <span class="head"
          ><span class="nm" title=${s.description}>${s.name}${s.default ? html`<nsb-chip title="A default for all sandboxes">default</nsb-chip>` : nothing}</span
          >${taken ? rowWarning(SKILL_NAME_TAKEN) : nothing}</span
        >
      </div>
      <nsb-icon-button class="rm" size="sm" label="Remove ${s.name} from ${this.sandbox || "this sandbox"}" tip="Remove" ?disabled=${this.disabled} @click=${() => void this.removeRow(s.id, this.listedIds())}
        >${barIcon("x")}</nsb-icon-button
      >
    </div>`;
  }

  render() {
    const used = effectiveSkillIds(this.skills, this.picks);
    // Only what the sandbox has; Choose opens the rest.
    const listed = this.skills.filter((s) => used.has(s.id));
    // Counted: the skills it really uses (one named like its own file is not written).
    const n = this.skills.filter((s) => used.has(s.id) && !this.taken(s)).length + this.yml.length;
    // The kit controls inside (checkboxes, the sheet) fire their own
    // composed `change`: it stops here, so the host's `change` is only the picks.
    const add = chooseButton("skills", null, () => void this.openAdd(), this.disabled);
    const body = html`${this.note ? html`<div class="note" role="note">${this.note}</div>` : nothing}
    ${listed.length === 0 && this.yml.length === 0
      ? !this.note
        ? html`<div class="empty">${PANEL_SECTIONS.skills.empty}</div>`
        : nothing
      : html`<div class="list">${listed.map((s) => this.renderRow(s))}${this.yml.map((f) => this.renderYml(f))}</div>`}`;
    const sheet = html`<nsb-skill-add-sheet mode="sandbox" .inSandbox=${this.skills.filter((s) => used.has(s.id) && !this.taken(s)).map((s) => s.id)}
      .nameTaken=${this.skills.filter((s) => this.taken(s)).map((s) => s.id)} @nsb-skills-added=${(e: CustomEvent<SkillsAddedDetail>) => this.onAdded(e)}></nsb-skill-add-sheet>`;
    // The sheet stays outside the folding body: a hidden parent keeps a modal from showing.
    return html`<section class="panel" aria-label="Skills" @change=${(e: Event) => e.stopPropagation()}>
      ${panelSection("skills", { count: n, dot: this.pending, actions: add, rows: body })}
      ${sheet}
    </section>`;
  }
}

customElements.define("nsb-skill-picker", NsbSkillPicker);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-skill-picker": NsbSkillPicker;
  }
}
