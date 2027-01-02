import { LitElement, css, html, nothing } from "lit";
import { live } from "lit/directives/live.js";
import { repeat } from "lit/directives/repeat.js";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/checkbox";
import type { NsbCheckbox } from "@nanosandbox/ui/checkbox";
import "@nanosandbox/ui/chip";
import "@nanosandbox/ui/icon-button";
import "@nanosandbox/ui/sheet";
import "@nanosandbox/ui/text-field";
import type { ValueDetail } from "@nanosandbox/ui/text-field";
import { type Draft, GETS_WORDS, type GetsEntry, type GetsEvent, type GetsGroup, type GetsKind, SEARCH_FROM, chosenIds, findEntries, getsCount, isOn, replaces, tickDraft } from "../gets";
import { boxSizing } from "../styles/shared";
import { barIcon, barIconStyles, kitIcon } from "./icons";

const ICONS = { skills: "book", mcp: "plug", variables: "key", artifacts: "file" } as const;

/** A note's path, drawn as one. */
const UPLOADS = "~/.uploads";

/**
 * "What it gets" of the launch form: a box for each kind of entry ({@link GetsGroup}) with how
 * many are chosen, the chosen ones (a click edits one, the cross leaves it out), and *Choose*,
 * which opens a drawer with all of them; nothing in it counts before *Use these*. It only draws:
 * each thing the user does is one `nsb-gets` (detail: a {@link GetsEvent}), and the caller sends
 * the changed `groups` back.
 */
export class NsbGets extends LitElement {
  static properties = {
    groups: { attribute: false },
    disabled: { type: Boolean },
    whose: {},
    choosing: { state: true },
    draft: { state: true },
    query: { state: true }
  };

  groups: readonly GetsGroup[] = [];
  disabled = false;
  /** Who gets it, in the drawer's words: "this sandbox" or "this project". */
  whose = "this sandbox";
  /** The kind whose checklist is open. */
  choosing: GetsKind | null = null;
  draft: Draft = {};
  query = "";
  /** The drawer's last group: it stays drawn while the drawer moves out. */
  private shown: GetsGroup | null = null;

  static styles = [
    boxSizing,
    barIconStyles,
    css`
      :host {
        display: grid;
        gap: 10px;
        min-width: 0;
        font-size: var(--fs-sm);
      }
      section {
        display: grid;
        gap: 10px;
        min-width: 0;
        padding: 11px 12px 11px 14px;
        border: 1px solid var(--border);
        border-radius: var(--radius-md);
      }
      header {
        display: flex;
        flex-wrap: wrap;
        align-items: center;
        gap: 8px;
        min-height: 28px;
      }
      header svg {
        flex: none;
        color: var(--text-muted);
      }
      header b {
        font-size: var(--fs-md);
        font-weight: 600;
      }
      small {
        font-size: var(--fs-sm);
        color: var(--text-muted);
      }
      .grow {
        flex: 1;
      }
      ul {
        margin: 0;
        padding: 0;
        list-style: none;
      }
      .tags {
        display: flex;
        flex-wrap: wrap;
        gap: 7px;
      }
      .tags li {
        display: flex;
        align-items: center;
        gap: 7px;
        max-width: 100%;
        min-height: 32px;
        padding-left: 11px;
        border: 1px solid transparent;
        border-radius: var(--radius-sm);
        background: var(--wash);
      }
      .tags li.own {
        border: 1px dashed var(--accent);
        background: none;
      }
      .tags li.held {
        padding-right: 11px;
      }
      .tags li.bad {
        border-color: var(--err);
      }
      .nm {
        min-width: 0;
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
      }
      button {
        padding: 0;
        border: 0;
        background: none;
        color: inherit;
        font: inherit;
        cursor: pointer;
      }
      button.nm:hover {
        text-decoration: underline;
      }
      button:focus-visible {
        outline: 2px solid var(--focus-ring);
        outline-offset: 2px;
      }
      .mono {
        font-family: var(--mono);
      }
      .mark {
        flex: none;
        color: var(--text-muted);
        font-size: var(--fs-xs);
      }
      .mark.needs {
        color: var(--warn);
      }
      .mark.err {
        color: var(--err);
      }
      .mark.needs:not(:disabled):hover {
        text-decoration: underline;
      }
      .tags nsb-icon-button svg {
        width: 11px;
        height: 11px;
        color: var(--text-muted);
      }
      p {
        margin: 0;
        color: var(--text-muted);
      }
      p.err {
        color: var(--err);
      }
      /* The icon stands before the drawer's title. */
      nsb-sheet > [slot="meta"] {
        order: -1;
        color: var(--text-muted);
      }
      nsb-sheet {
        --sheet-width: 480px;
      }
      .top {
        display: flex;
        flex-wrap: wrap;
        gap: 8px;
        margin: 4px 0 16px;
      }
      .top nsb-text-field {
        width: 100%;
      }
      .count {
        margin: 0 0 6px;
        color: var(--text);
        font-weight: 500;
      }
      .choices li {
        display: flex;
        align-items: flex-start;
        gap: 11px;
        padding: 10px 0;
      }
      .choices li + li {
        border-top: 1px solid var(--border-subtle);
      }
      .choices nsb-checkbox {
        flex: none;
        margin-top: 1px;
      }
      .what {
        flex: 1;
        display: grid;
        gap: 2px;
        min-width: 0;
        cursor: pointer;
      }
      .what b {
        display: flex;
        align-items: center;
        gap: 8px;
        min-width: 0;
        font-size: var(--fs-md);
        font-weight: 600;
      }
      .what small {
        overflow-wrap: anywhere;
      }
    `
  ];

  private fire(detail: GetsEvent): void {
    this.dispatchEvent(new CustomEvent<GetsEvent>("nsb-gets", { detail }));
  }

  private open(kind: GetsKind): void {
    this.draft = {};
    this.query = "";
    this.choosing = kind;
  }

  private use(group: GetsGroup): void {
    this.fire({ do: "use", kind: group.kind, ids: chosenIds(group, this.draft) });
    this.choosing = null;
  }

  private renderTag(group: GetsGroup, e: GetsEntry) {
    const { kind } = group;
    const mono = kind === "variables" ? "" : "mono";
    const title = e.problem ?? e.held ?? (e.about ? `${e.name}: ${e.about}` : e.name);
    return html`<li class="${e.own ? "own" : ""} ${e.problem ? "bad" : ""} ${e.held ? "held" : ""}" data-id=${e.id}>
      ${group.can.edit && !e.own
        ? html`<button class="nm ${mono}" aria-label="Edit ${e.name}" title=${title} ?disabled=${this.disabled} @click=${() => this.fire({ do: "edit", kind, id: e.id })}>${e.name}</button>`
        : html`<span class="nm ${mono}" title=${title}>${e.name}</span>`}
      ${e.secret ? html`<span class="mark">secret</span>` : nothing}
      ${e.own ? html`<span class="mark ${e.problem ? "err" : ""}" role=${e.problem ? "alert" : nothing}>${e.problem ?? "only here"}</span>` : nothing}
      ${e.needs
        ? html`<button class="mark needs" aria-label="${e.needs.label} ${e.name}" title=${e.needs.off ?? nothing} ?disabled=${this.disabled || e.needs.busy || e.needs.off !== undefined} @click=${() => this.fire({ do: "act", kind, id: e.id })}>${e.needs.label}</button>`
        : nothing}
      ${e.held
        ? nothing
        : html`<nsb-icon-button size="sm" label="Leave out ${e.name}" tip="Leave out" ?disabled=${this.disabled} @click=${() => this.fire({ do: "leave", kind, id: e.id })}>${barIcon("x")}</nsb-icon-button>`}
    </li>`;
  }

  private renderButtons(group: GetsGroup) {
    const { kind, can } = group;
    const { name, one } = GETS_WORDS[kind];
    const any = group.entries.some((e) => !e.own);
    return html`${can.choose && any
      ? html`<nsb-button class="choose" size="sm" label="Choose ${name}" ?disabled=${this.disabled} @click=${() => this.open(kind)}>${barIcon("lines")}Choose</nsb-button>`
      : nothing}
    ${can.upload ? html`<nsb-button class="upload" size="sm" label=${can.upload === "library" ? "Upload to library" : "Upload files for this sandbox"} ?disabled=${this.disabled} @click=${() => this.fire({ do: "upload", kind, library: can.upload === "library" })}>${barIcon("upload")}Upload</nsb-button>` : nothing}
    ${can.new ? html`<nsb-button class="new" size="sm" label="New ${one} for ${name}" ?disabled=${this.disabled} @click=${() => this.fire({ do: "new", kind })}>${barIcon("plus")}New</nsb-button>` : nothing}
    ${can.import && !any ? html`<nsb-button class="import" size="sm" label="Import ${name}" ?disabled=${this.disabled} @click=${() => this.fire({ do: "import", kind })}>${barIcon("upload")}Import</nsb-button>` : nothing}`;
  }

  private renderGroup(group: GetsGroup) {
    const { name } = GETS_WORDS[group.kind];
    const mine = group.entries.filter((e) => e.on);
    return html`<section class=${group.kind} aria-label=${name}>
      <header>${barIcon(ICONS[group.kind])}<b>${name}</b>${group.off === undefined ? html`<small>${getsCount(group)}</small><span class="grow"></span>${this.renderButtons(group)}` : nothing}</header>
      ${group.off !== undefined
        ? html`<p role="note">${group.off}</p>`
        : mine.length > 0
          ? html`<ul class="tags" aria-label="Chosen ${name}">${repeat(mine, (e) => e.id, (e) => this.renderTag(group, e))}</ul>
              ${group.note ? html`<p role="note">${group.note.split(UPLOADS).map((part, i) => html`${i > 0 ? html`<code class="mono">${UPLOADS}</code>` : nothing}${part}`)}</p>` : nothing}`
          : nothing}
    </section>`;
  }

  private renderChoice(group: GetsGroup, e: GetsEntry) {
    const on = isOn(e, this.draft);
    const other = replaces(group.entries, this.draft, e);
    const off = e.held !== undefined || (e.problem !== undefined && !on);
    const tick = (to: boolean) => (this.draft = tickDraft(group.entries, this.draft, e.id, to));
    return html`<li data-id=${e.id}>
      <nsb-checkbox label="Use ${e.name}" .checked=${live(on)} ?disabled=${off} @change=${(ev: Event) => tick((ev.currentTarget as NsbCheckbox).checked)}></nsb-checkbox>
      <span class="what" @click=${() => !off && tick(!on)}>
        <b><span class="nm">${e.name}</span>${e.secret ? html`<nsb-chip>secret</nsb-chip>` : nothing}</b>
        ${e.about ? html`<small class=${group.kind === "variables" ? "mono" : ""}>${e.about}</small>` : nothing}
        ${e.problem ? html`<p class="err">${e.problem}</p>` : nothing}
        ${(e.held ?? e.given) ? html`<small>${e.held ?? e.given}</small>` : nothing}
        ${other ? html`<small>replaces ${other.name} in ${this.whose}</small>` : nothing}
      </span>
      ${e.needs && on
        ? html`<nsb-button class="act" size="sm" variant="text" label="${e.needs.label} ${e.name}" title=${e.needs.off ?? nothing} ?loading=${e.needs.busy} ?disabled=${e.needs.busy || e.needs.off !== undefined} @click=${() => this.fire({ do: "act", kind: group.kind, id: e.id })}>${e.needs.label}</nsb-button>`
        : nothing}
      ${group.can.edit ? html`<nsb-icon-button size="sm" label="Edit ${e.name}" tip="Edit" @click=${() => this.fire({ do: "edit", kind: group.kind, id: e.id })}>${barIcon("edit")}</nsb-icon-button>` : nothing}
    </li>`;
  }

  private renderDrawer() {
    const open = this.groups.find((g) => g.kind === this.choosing);
    this.shown = open ?? this.shown;
    const group = this.shown;
    if (!group) return nothing;
    const { kind, can } = group;
    const words = GETS_WORDS[kind];
    const all = group.entries.filter((e) => !e.own);
    const found = findEntries(group, this.query);
    return html`<nsb-sheet heading="${words.name} for ${this.whose}" .open=${open !== undefined} @close=${() => (this.choosing = null)} @change=${(e: Event) => e.stopPropagation()}>
      ${kitIcon(ICONS[kind], "meta")}
      <div class="top">
        ${can.import ? html`<nsb-button class="import" @click=${() => this.fire({ do: "import", kind })}>${barIcon("upload")}${words.bring}</nsb-button>` : nothing}
        ${can.new ? html`<nsb-button class="new" @click=${() => this.fire({ do: "new", kind })}>${barIcon("plus")}${words.make}</nsb-button>` : nothing}
        ${can.upload ? html`<nsb-button class="upload" @click=${() => this.fire({ do: "upload", kind, library: true })}>${barIcon("upload")}Upload to library</nsb-button>` : nothing}
        ${all.length >= SEARCH_FROM
          ? // free text: what to look for.
            html`<nsb-text-field type="search" label="Search" placeholder="Search" .value=${live(this.query)} @input=${(e: CustomEvent<ValueDetail>) => (this.query = e.detail.value)}></nsb-text-field>`
          : nothing}
      </div>
      <p class="count" role="status">${chosenIds(group, this.draft).length} of ${all.length} selected</p>
      ${found.length > 0 ? html`<ul class="choices">${repeat(found, (e) => e.id, (e) => this.renderChoice(group, e))}</ul>` : html`<p>Nothing found.</p>`}
      <nsb-button slot="footer" @click=${() => (this.choosing = null)}>Cancel</nsb-button>
      <nsb-button slot="footer" class="use" variant="filled" @click=${() => this.use(group)}>Use these</nsb-button>
    </nsb-sheet>`;
  }

  render() {
    return html`${this.groups.map((g) => this.renderGroup(g))}${this.renderDrawer()}`;
  }
}

customElements.define("nsb-gets", NsbGets);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-gets": NsbGets;
  }
}
