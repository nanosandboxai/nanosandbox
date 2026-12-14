import { LitElement, css, html, nothing } from "lit";
import { live } from "lit/directives/live.js";
import { boxSizing } from "../styles/shared";
import { NO_SKILL_PICKS, effectiveSkillIds, tickSkill } from "../skill-picks";
import type { EntryPicks } from "../ipc/bindings/EntryPicks";
import type { SkillEntry } from "../ipc/bindings/SkillEntry";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/checkbox";
import "@nanosandbox/ui/chip";
import type { NsbCheckbox } from "@nanosandbox/ui/checkbox";
import "./nsb-skill-add-sheet";
import type { NsbSkillAddSheet, SkillsAddedDetail } from "./nsb-skill-add-sheet";
import { barIcon, barIconStyles } from "./icons";

/** Where the picker sits: the sandbox panel (an uppercase cap, one line per skill) or a form / the drawer (a group heading, the description under the name). */
export type SkillPickerVariant = "panel" | "form";

/**
 * The skill picker (sketch 3f, 3c), shared by the sandbox panel's Skills
 * section, the Sandboxes drawer's Skills tab and the New sandbox sheet's
 * Skills group: every store skill as a row — a checkbox (ticked = the
 * sandbox uses it: a default it does not exclude, or one it picks), the
 * name, a `default` chip for a default for all sandboxes, and the
 * description. Unticking a default records it in `excluded`
 * (`skill-picks.ts` `tickSkill`, the mirror of the Rust
 * `skill_store::effective`). The heading counts the ticked skills;
 * **Add skills** opens the Add skills sheet in sandbox mode (adds to the
 * store if needed) and ticks what it added.
 *
 * Properties: `skills: SkillEntry[]`, `picks: EntryPicks`, `variant`,
 * `disabled` (boxes and Add off), `note` (shown above the rows, e.g. an
 * agent that can't use skills).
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
    note: {}
  };

  skills: SkillEntry[] = [];
  picks: EntryPicks = NO_SKILL_PICKS;
  variant: SkillPickerVariant = "form";
  disabled = false;
  note = "";

  static styles = [
    boxSizing,
    barIconStyles,
    css`
      :host {
        display: block;
        min-width: 0;
        font-size: 12.5px;
      }
      .gh {
        display: flex;
        align-items: center;
        gap: 8px;
        min-height: 26px;
      }
      .gh h4 {
        margin: 0;
        font-size: 12px;
        font-weight: 600;
        color: var(--text-subtle);
      }
      .gh .n {
        font-weight: 400;
        color: var(--text-muted);
        margin-left: 6px;
      }
      /* The panel's section head, as Changed files above it. */
      .cap {
        font-size: 10.5px;
        text-transform: uppercase;
        letter-spacing: 0.08em;
        color: var(--text-muted);
        font-weight: 600;
      }
      .panel .gh .n {
        margin-left: 0;
        font: 11px var(--mono);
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
      .nm {
        display: inline-flex;
        align-items: center;
        gap: 4px;
        flex: none;
        font: 12px var(--mono);
        color: var(--text);
        white-space: nowrap;
      }
      .d {
        min-width: 0;
        font-size: 11.5px;
        color: var(--text-muted);
        white-space: nowrap;
        overflow: hidden;
        text-overflow: ellipsis;
      }
      .note,
      .empty {
        padding: 6px 0;
        font-size: 12px;
        color: var(--text-muted);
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
    await this.renderRoot.querySelector<NsbSkillAddSheet>("nsb-skill-add-sheet")?.show();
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

  private renderRow(s: SkillEntry, used: Set<string>) {
    return html`<div class="it" data-id=${s.id}>
      <nsb-checkbox label="Use ${s.name}" .checked=${live(used.has(s.id))} ?disabled=${this.disabled} @change=${(e: Event) => this.toggle(s.id, (e.currentTarget as NsbCheckbox).checked)}></nsb-checkbox>
      <div class="lab">
        <span class="nm">${s.name}${s.default ? html`<nsb-chip title="A default for all sandboxes">default</nsb-chip>` : nothing}</span>
        <span class="d" title=${s.description}>${s.description}</span>
      </div>
    </div>`;
  }

  render() {
    const used = effectiveSkillIds(this.skills, this.picks);
    const n = this.skills.filter((s) => used.has(s.id)).length;
    const panel = this.variant === "panel";
    // The kit controls inside (checkboxes, the sheet) fire their own
    // composed `change`: it stops here, so the host's `change` is only the picks.
    return html`<section class=${panel ? "panel" : "form"} aria-label="Skills" @change=${(e: Event) => e.stopPropagation()}>
      <div class="gh">
        ${panel ? html`<span class="cap">Skills</span><span class="n">${n}</span>` : html`<h4>Skills ${this.skills.length > 0 ? html`<span class="n">${n} of ${this.skills.length}</span>` : nothing}</h4>`}
        <nsb-button size="sm" variant="ghost" ?disabled=${this.disabled} @click=${() => void this.openAdd()}>${barIcon("plus")}Add skills</nsb-button>
      </div>
      ${this.note ? html`<div class="note" role="note">${this.note}</div>` : nothing}
      ${this.skills.length === 0
        ? html`<div class="empty">No skills in the store yet.</div>`
        : html`<div class="list">${this.skills.map((s) => this.renderRow(s, used))}</div>`}
      <nsb-skill-add-sheet mode="sandbox" @nsb-skills-added=${(e: CustomEvent<SkillsAddedDetail>) => this.onAdded(e)}></nsb-skill-add-sheet>
    </section>`;
  }
}

customElements.define("nsb-skill-picker", NsbSkillPicker);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-skill-picker": NsbSkillPicker;
  }
}
