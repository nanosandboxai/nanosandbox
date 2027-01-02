import { LitElement, css, html, nothing } from "lit";
import { live } from "lit/directives/live.js";
import { boxSizing } from "../styles/shared";
import { NO_SKILL_PICKS, SET_BY_SANDBOX_YML, SKILL_NAME_TAKEN, effectiveSkillIds, tickSkill } from "../skill-picks";
import type { EntryPicks } from "../ipc/bindings/EntryPicks";
import type { SkillEntry } from "../ipc/bindings/SkillEntry";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/checkbox";
import "@nanosandbox/ui/chip";
import "@nanosandbox/ui/icon-button";
import type { NsbCheckbox } from "@nanosandbox/ui/checkbox";
import "./nsb-skill-add-sheet";
import type { NsbSkillAddSheet, SkillsAddedDetail } from "./nsb-skill-add-sheet";
import { barIcon, barIconStyles } from "./icons";
import { PANEL_SECTIONS } from "../panel-sections";
import { chooseButton, panelSection } from "./panel-parts";
import { rowWarning, rowWarningStyles } from "./row-warning";

/** Where the picker sits: the sandbox panel (an uppercase cap, one line per skill, the description only as the name's tooltip) or a form / the drawer (a group heading, the description under the name). */
export type SkillPickerVariant = "panel" | "form";

/**
 * The skill picker (sketch 3f, 3c), shared by the sandbox panel's Skills
 * section, the Sandboxes drawer's Skills tab and the New sandbox sheet's
 * Skills group.
 *
 * As a checklist (`variant="form"`: the drawer tab and the New sandbox
 * sheet): every store skill as a row — a checkbox (ticked = the sandbox
 * uses it: a default it does not exclude, or one it picks), the name, a
 * `default` chip for a default for all sandboxes, and the description.
 * Unticking a default records it in `excluded` (`skill-picks.ts`
 * `tickSkill`, the mirror of the Rust `skill_store::effective`). The
 * heading counts the ticked skills.
 *
 * In the panel (`variant="panel"`) it lists only the skills the sandbox
 * has (`picks`, staged ones included), each with a remove button
 * ("Remove from <sandbox>") at the row's right end: removing stages the
 * same un-pick as unticking (a default is excluded, a pick dropped), so the
 * row goes until Discard brings it back. An empty section says
 * "No skills in this sandbox.". The section folds (the kit `nsb-disclosure`,
 * remembered as `panel.skills`): Add skills stays on its header line,
 * folded or not.
 *
 * **Add skills** opens the Add skills sheet in sandbox mode (adds to the
 * store if needed; the skills the sandbox has say "In this sandbox"; the
 * panel opens it on Installed when the store has a skill the sandbox does
 * not) and picks what it added.
 *
 * The sandbox's own skill files (`yml`: from its sandbox.yml, the TUI or
 * the CLI) follow as rows with a `sandbox.yml` chip (a ticked, disabled
 * box in the checklist; no remove button in the panel); a store skill with
 * the same name can't be ticked (Apply would overwrite the file).
 *
 * Properties: `skills: SkillEntry[]`, `picks: EntryPicks`, `yml: string[]`, `variant`,
 * `sandbox` (the remove buttons' tooltip), `disabled` (boxes, remove and
 * Add off), `note` (shown above the rows, e.g. an agent that can't use
 * skills), `pending` (panel: the header's dot).
 *
 * Events: `change` (detail: the new {@link EntryPicks}; the host sets
 * `picks`), and the sheet's `nsb-skills-added` (bubbling, composed: the
 * host may read the store again).
 */
export class NsbSkillPicker extends LitElement {
  static properties = {
    skills: { attribute: false },
    picks: { attribute: false },
    variant: {},
    disabled: { type: Boolean },
    note: {},
    pending: { type: Boolean },
    yml: { attribute: false },
    sandbox: {}
  };

  skills: SkillEntry[] = [];
  picks: EntryPicks = NO_SKILL_PICKS;
  variant: SkillPickerVariant = "form";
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
      .gh {
        display: flex;
        align-items: center;
        gap: 8px;
        min-height: 26px;
      }
      .gh h4 {
        margin: 0;
        font-size: var(--fs-sm);
        font-weight: 600;
        color: var(--text-subtle);
      }
      .gh .n {
        font-weight: 400;
        color: var(--text-muted);
        margin-left: 6px;
      }
      /* Add skills: the button's box ends on the rows' right edge (no offset). */
      .gh nsb-button {
        margin-left: auto;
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
      .it nsb-checkbox {
        flex: none;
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
      .d {
        min-width: 0;
        font-size: var(--fs-xs);
        color: var(--text-muted);
        white-space: nowrap;
        overflow: hidden;
        text-overflow: ellipsis;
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
    const tab = this.variant === "panel" && this.skills.some((s) => !used.has(s.id)) ? "installed" : "catalog";
    await this.renderRoot.querySelector<NsbSkillAddSheet>("nsb-skill-add-sheet")?.show(tab);
  }


  /**
   * The panel's remove: stage the un-pick, then move focus to the next
   * row's remove button, else the previous row's, else Add (the row and its
   * button are gone, so focus would fall to the page).
   */
  private async removeRow(id: string, ids: readonly string[]): Promise<void> {
    const i = ids.indexOf(id);
    const next = ids[i + 1] ?? ids[i - 1];
    this.toggle(id, false);
    await this.updateComplete;
    const target = next === undefined ? null : this.renderRoot.querySelector<HTMLElement>(`.it[data-id="${next}"] nsb-icon-button.rm`);
    (target ?? this.renderRoot.querySelector<HTMLElement>("nsb-button.add, nsb-button.choose"))?.focus();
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
      ${this.variant === "panel" ? nothing : html`<nsb-checkbox label="${name} (set by sandbox.yml)" checked disabled></nsb-checkbox>`}
      <div class="lab">
        <span class="nm">${name}<nsb-chip title=${SET_BY_SANDBOX_YML}>sandbox.yml</nsb-chip></span>
      </div>
    </div>`;
  }

  private renderRow(s: SkillEntry, used: Set<string>) {
    const taken = this.taken(s);
    const panel = this.variant === "panel";
    return html`<div class="it ${taken ? "dis" : ""}" data-id=${s.id}>
      ${panel
        ? nothing
        : html`<nsb-checkbox
            label="Use ${s.name}"
            .checked=${live(used.has(s.id) && !taken)}
            ?disabled=${this.disabled || taken}
            @change=${(e: Event) => this.toggle(s.id, (e.currentTarget as NsbCheckbox).checked)}
          ></nsb-checkbox>`}
      <div class="lab">
        <span class="head"
          ><span class="nm" title=${this.variant === "panel" ? s.description : nothing}>${s.name}${s.default ? html`<nsb-chip title="A default for all sandboxes">default</nsb-chip>` : nothing}</span
          >${taken ? rowWarning(SKILL_NAME_TAKEN) : nothing}</span
        >
        ${panel ? nothing : html`<span class="d" title=${s.description}>${s.description}</span>`}
      </div>
      ${panel
        ? html`<nsb-icon-button class="rm" size="sm" label="Remove ${s.name} from ${this.sandbox || "this sandbox"}" tip="Remove" ?disabled=${this.disabled} @click=${() => void this.removeRow(s.id, this.listedIds())}
            >${barIcon("x")}</nsb-icon-button
          >`
        : nothing}
    </div>`;
  }

  render() {
    const used = effectiveSkillIds(this.skills, this.picks);
    const panel = this.variant === "panel";
    // The panel lists only what the sandbox has; the checklist every store skill.
    const listed = panel ? this.skills.filter((s) => used.has(s.id)) : this.skills;
    // Counted: the skills it really uses (one named like its own file is not written).
    const n = this.skills.filter((s) => used.has(s.id) && !this.taken(s)).length + this.yml.length;
    // The kit controls inside (checkboxes, the sheet) fire their own
    // composed `change`: it stops here, so the host's `change` is only the picks.
    const add = panel ? chooseButton("skills", null, () => void this.openAdd(), this.disabled) : html`<nsb-button class="add" size="sm" variant="ghost" ?disabled=${this.disabled} @click=${() => void this.openAdd()}
      >${barIcon("plus")}Add skills</nsb-button
    >`;
    const body = html`${this.note ? html`<div class="note" role="note">${this.note}</div>` : nothing}
    ${listed.length === 0 && this.yml.length === 0
      ? panel && !this.note
        ? html`<div class="empty">${PANEL_SECTIONS.skills.empty}</div>`
        : nothing
      : html`<div class="list">${listed.map((s) => this.renderRow(s, used))}${this.yml.map((f) => this.renderYml(f))}</div>`}`;
    const sheet = html`<nsb-skill-add-sheet mode="sandbox" .inSandbox=${this.skills.filter((s) => used.has(s.id) && !this.taken(s)).map((s) => s.id)}
      .nameTaken=${this.skills.filter((s) => this.taken(s)).map((s) => s.id)} @nsb-skills-added=${(e: CustomEvent<SkillsAddedDetail>) => this.onAdded(e)}></nsb-skill-add-sheet>`;
    if (panel) {
      // The sheet stays outside the folding body: a hidden parent keeps a modal from showing.
      return html`<section class="panel" aria-label="Skills" @change=${(e: Event) => e.stopPropagation()}>
        ${panelSection("skills", { count: n, dot: this.pending, actions: add, rows: body })}
        ${sheet}
      </section>`;
    }
    return html`<section class="form" aria-label="Skills" @change=${(e: Event) => e.stopPropagation()}>
      <div class="gh">
        <h4>Skills ${this.skills.length > 0 ? html`<span class="n">${n} of ${this.skills.length}</span>` : nothing}</h4>
        ${add}
      </div>
      ${body} ${sheet}
    </section>`;
  }
}

customElements.define("nsb-skill-picker", NsbSkillPicker);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-skill-picker": NsbSkillPicker;
  }
}
