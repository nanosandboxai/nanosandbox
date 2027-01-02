// What the Workspace's side panel is made of. A sandbox of this computer
// (`nsb-ws-drawer`) and one in an add-on's place (`nsb-place-panel`) are drawn
// with the same parts, in the same order.
import { css, html, nothing, type TemplateResult } from "lit";
import type { MenuEntry } from "@nanosandbox/ui/menu";
import type { StatusTone } from "@nanosandbox/ui/status-dot";
import type { AgentSession } from "../ipc/bindings/AgentSession";
import { deleteLabel, sessionMeta, switchLabel } from "../conversations";
import { barIcon, kitIcon, type BarIconName } from "./icons";
import "./nsb-agent-icon";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/icon-button";
import "@nanosandbox/ui/menu";
import "@nanosandbox/ui/progress";
import "@nanosandbox/ui/status-dot";
import "@nanosandbox/ui/tooltip";

/** Below this panel width the actions bar shows icons only (with tooltips). */
export const NARROW_PANEL = 300;

/** An icon of the title. */
export interface PanelAction {
  value: string;
  label: string;
  icon: BarIconName;
  /** Why it can't be done now. */
  off: string | null;
  busy: boolean;
}

export interface PanelHead {
  width: number;
  agent: string | null;
  tone: StatusTone;
  state: string;
  /** The name shown, and the sandbox's own. */
  name: string;
  sandbox: string;
  actions: readonly PanelAction[];
  menu: MenuEntry[];
  run: (value: string) => void;
  /** The second line. */
  where: unknown;
  meters: unknown;
}

/** The card at the panel's top: who, how it does, what can be done; where it works; what it uses. */
export function panelHead(h: PanelHead): TemplateResult {
  return html`<section class="summary" aria-label="Summary">
    <div class="line top">
      ${h.width < NARROW_PANEL ? nothing : html`<nsb-agent-icon .agent=${h.agent}></nsb-agent-icon>`}
      <nsb-status-dot tone=${h.tone} label=${h.state}></nsb-status-dot>
      <span class="name" title=${h.sandbox}>${h.name}</span>
      <span class="acts">${h.actions.map(
        (a) => html`<nsb-icon-button size="sm" class="act" data-action=${a.value} label="${a.label} ${h.sandbox}" tip=${a.label} ?disabled=${a.off !== null || a.busy} title=${a.off ?? nothing} @click=${() => h.run(a.value)}
          >${a.busy ? html`<nsb-progress circular plain size="14" label="${a.label}"></nsb-progress>` : barIcon(a.icon)}</nsb-icon-button
        >`
      )}</span>
      <nsb-menu label="Sandbox actions" align="end" .items=${h.menu} @select=${(e: CustomEvent<{ value: string }>) => h.run(e.detail.value)}>
        <nsb-icon-button slot="trigger" size="sm" label="More actions for ${h.sandbox}" tip="More">${barIcon("more")}</nsb-icon-button>
      </nsb-menu>
    </div>
    <div class="line where">${h.where}</div>
    ${h.meters}
  </section>`;
}

/** CPU and RAM: each what it says, its tooltip and how full it is (percent). */
export function panelMeters(cpu: { text: string; title: string | null; pct: number }, ram: { text: string; title: string | null; pct: number }): TemplateResult {
  const full = (pct: number) => Math.min(100, pct);
  return html`<div class="meters">
    <div>
      <span title=${cpu.title ?? nothing}>CPU ${cpu.text}</span>
      <nsb-progress .value=${full(cpu.pct)} label="CPU"></nsb-progress>
    </div>
    <div>
      <span title=${ram.title ?? nothing}>RAM ${ram.text}</span>
      <nsb-progress .value=${full(ram.pct)} label="Memory"></nsb-progress>
    </div>
  </div>`;
}

/** A button of the actions bar at the panel's foot. */
export function panelBarButton(width: number, b: { icon: BarIconName; label: string; title: string; run: () => void; off?: boolean }): TemplateResult {
  if (width < NARROW_PANEL) {
    return html`<nsb-tooltip text=${b.title}>
      <nsb-button icon-only label=${b.label} ?disabled=${b.off ?? false} @click=${b.run}>${kitIcon(b.icon, "icon")}</nsb-button>
    </nsb-tooltip>`;
  }
  return html`<nsb-button title=${b.title} ?disabled=${b.off ?? false} @click=${b.run}>${kitIcon(b.icon, "icon")}${b.label}</nsb-button>`;
}

/** An output's row: icon, name, the folder only where names collide. */
export function outputRow(o: { repo: string; path: string; name: string; folder: string | null; on: boolean; open: () => void }, end: unknown): TemplateResult {
  return html`<div class="outr">
    <button class="outf ${o.on ? "on" : ""}" aria-pressed=${o.on ? "true" : "false"} data-repo=${o.repo} data-path=${o.path} title=${o.path} @click=${o.open}>
      ${barIcon("file")}<span class="nm">${o.name}</span>${o.folder ? html`<span class="in">${o.folder}</span>` : nothing}
    </button>
    ${end}
  </div>`;
}

/** A repository's row: its name and totals, and what is done with it. */
export function repositoryRow(r: { width: number; name: string; title: string; on: string | null; add: string | null; del: string | null; open: () => void }, end: unknown): TemplateResult {
  return html`<div class="brow repo ${r.width < NARROW_PANEL ? "narrow" : ""}">
    <button class="bmain" title=${r.title} @click=${r.open}>
      ${barIcon("fork")}<span class="nm">${r.name}</span>${r.on ? html`<span class="on">On ${r.on}</span>` : nothing}<span class="tot"
        >${r.add ? html`<span class="add">${r.add}</span>` : nothing} ${r.del ? html`<span class="del">${r.del}</span>` : nothing}</span
      >
    </button>
    ${end}
  </div>`;
}

/** The rows of the Sessions section, and of others with a title and a line under it. */
export const rowStyles = css`
  .rows {
    display: flex;
    flex-direction: column;
  }
  .it {
    display: flex;
    align-items: center;
    gap: 4px;
    min-width: 0;
    padding: 5px 0;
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
    gap: 1px;
  }
  .tl {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
  }
  .t {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-size: var(--fs-sm);
    color: var(--text);
  }
  .why {
    display: inline-flex;
    flex: none;
  }
  .tl nsb-chip {
    flex: none;
  }
  .m {
    font-size: var(--fs-xs);
    color: var(--text-muted);
    white-space: nowrap;
  }
`;

export interface SessionRow {
  /** Its pane's name, in labels. */
  pane: string;
  session: AgentSession;
  now: number;
  /** Beside the title. */
  chip?: unknown;
  /** Why it can't be continued: it is open. */
  open?: string | null;
  attach: () => void;
  /** Null when its agent can't delete one; `off` says why this one can't go. */
  remove: { off: string | null; run: () => void } | null;
}

/** A saved conversation, with Continue and Delete. */
export function sessionRow({ pane, session: s, now, chip = nothing, open = null, attach, remove }: SessionRow): TemplateResult {
  return html`<div class="it" data-session=${s.id}>
    <span class="lab">
      <span class="tl"><span class="t" title=${s.title}>${s.title}</span>${chip}</span>
      <span class="m">${sessionMeta(s, now)}</span>
    </span>
    <span class="why" title=${open ?? nothing}
      ><nsb-icon-button class="attach" size="sm" label=${switchLabel(pane, s.title)} tip="Continue" ?disabled=${open !== null} @click=${attach}
        >${barIcon("attach")}</nsb-icon-button
      ></span
    >
    ${remove
      ? html`<span class="why" title=${remove.off ?? nothing}
          ><nsb-icon-button class="delete" size="sm" label=${deleteLabel(s.title)} tip="Delete" ?disabled=${remove.off !== null} @click=${remove.run}
            >${barIcon("trash")}</nsb-icon-button
          ></span
        >`
      : nothing}
  </div>`;
}

/** The Details section's list. */
export const factStyles = css`
  dl {
    display: grid;
    grid-template-columns: 64px minmax(0, 1fr);
    gap: 6px 10px;
    align-items: baseline;
    margin: 0;
    font-size: var(--fs-sm);
  }
  dt,
  dd {
    margin: 0;
    min-width: 0;
  }
  dt {
    color: var(--text-muted);
  }
  dd {
    overflow-wrap: anywhere;
  }
  .mono {
    font: var(--fs-xs) var(--mono);
  }
  .id {
    display: flex;
    align-items: center;
    gap: 4px;
  }
`;

/** A line of Details; none without a value. */
export const factLine = (name: string, value: unknown) => (value ? html`<dt>${name}</dt><dd>${value}</dd>` : nothing);

/** The last line of Details. */
export const idLine = (id: string, copy: () => void) =>
  html`<dt>ID</dt><dd class="id"><span class="mono">${id}</span><nsb-icon-button size="sm" label="Copy ID" @click=${copy}>${barIcon("copy")}</nsb-icon-button></dd>`;

/** Why something could not be read, and the way to read it again at once. */
export const failedNote = (why: string, again: () => void) =>
  html`<p class="note" role="alert">${why} <nsb-button size="sm" variant="text" @click=${again}>Try again</nsb-button></p>`;
