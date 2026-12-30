import { css, html, nothing } from "lit";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/icon-button";
import "@nanosandbox/ui/menu";
import "@nanosandbox/ui/progress";
import "@nanosandbox/ui/status-dot";
import "@nanosandbox/ui/tooltip";
import type { MenuEntry } from "@nanosandbox/ui/menu";
import type { StatusTone } from "@nanosandbox/ui/status-dot";
import type { LastRun } from "../ipc/bindings/LastRun";
import type { SandboxAction } from "../ipc/bindings/SandboxAction";
import type { SandboxRow } from "../ipc/bindings/SandboxRow";
import { isMac } from "../keymap";
import { drawerMenu, headerPlan, statusLine, type HeaderButton, type MenuAction } from "../sandbox-drawer";
import "./nsb-agent-icon";
import { barIcon, kitIcon } from "./icons";

/** The ••• button's shortcut hint (⌘. on macOS, Ctrl+Shift+. elsewhere). */
export function moreKey(mac: boolean = isMac()): string {
  return mac ? "⌘." : "Ctrl+Shift+.";
}

/** The status dot's tone for a row state. */
export function stateTone(state: SandboxRow["state"]): StatusTone {
  switch (state) {
    case "running":
      return "ok";
    case "starting":
    case "paused":
    case "pausing":
    case "resuming":
    case "snapshotting":
    case "held":
    case "stopping":
    case "restarting":
    case "removing":
      return "warn";
    case "error":
      return "error";
    case "stopped":
      return "idle";
  }
}

export interface HeaderOptions {
  row: SandboxRow;
  capabilities: readonly string[];
  now: number;
  lastRun: LastRun | null;
  /** A starting sandbox's boot phase label ("Starting microVM"), when known. */
  phase: string | null;
  /** The sandbox action under way (the page's), if any. */
  inflight: SandboxAction | null;
  /** A ••• action of the drawer runs (Snapshot, Fork, Recreate, Reveal). */
  menuBusy: boolean;
  /** The app created it (Recreate is offered). */
  canRecreate: boolean;
  onAction: (action: SandboxAction) => void;
  onOpen: () => void;
  onShowLog: () => void;
  onMenu: (value: MenuAction) => void;
  onClose: () => void;
}

const spinner = (slot?: string) => html`<nsb-progress slot=${slot ?? nothing} circular plain size="14" aria-hidden="true"></nsb-progress>`;

/** A labelled header button (the filled primary, or Show log / Stop). */
function labelled(b: HeaderButton, o: HeaderOptions, filled: boolean, busy: boolean) {
  const pressed = b.busy === true || (b.kind === "action" && o.inflight === b.action);
  const run = () => (b.kind === "open" ? o.onOpen() : b.kind === "showlog" ? o.onShowLog() : b.action && o.onAction(b.action));
  return html`<nsb-button
    class=${filled ? "primary" : "second"}
    variant=${filled ? "filled" : "outline"}
    size="sm"
    ?disabled=${b.disabled !== null || (busy && b.kind !== "open")}
    aria-busy=${pressed ? "true" : nothing}
    title=${b.disabled ?? (b.kind === "action" ? `${b.label} ${o.row.name}` : b.label)}
    @click=${run}
    >${pressed ? spinner("icon") : b.icon ? kitIcon(b.icon, "icon") : nothing}${pressed ? b.doing : b.label}</nsb-button
  >`;
}

/** An icon button of the state (Restart, Stop): the spinner and its in-flight name while pressed. */
function iconAction(b: HeaderButton, o: HeaderOptions, busy: boolean) {
  const pressed = b.busy === true || o.inflight === b.action;
  const label = pressed ? `${b.doing} ${o.row.name}` : `${b.label} ${o.row.name}`;
  return html`<nsb-icon-button
    class="ia"
    label=${pressed ? label : (b.disabled ?? label)}
    tip=${pressed ? (b.doing ?? "") : b.disabled === null ? b.label : ""}
    aria-busy=${pressed ? "true" : nothing}
    ?disabled=${b.disabled !== null || busy}
    @click=${() => b.action && o.onAction(b.action)}
    >${pressed ? spinner() : b.icon ? barIcon(b.icon) : nothing}</nsb-icon-button
  >`;
}

function menuEntries(o: HeaderOptions): MenuEntry[] {
  return drawerMenu(o.row, o.capabilities, o.canRecreate).map((e) =>
    "separator" in e ? e : { value: e.value, label: e.label, icon: kitIcon(e.icon), danger: e.danger, disabled: e.disabled, title: e.title }
  );
}

/**
 * The drawer's header (sketch 2c): line 1 is the status dot and the name
 * (one line, ellipsis, full name as tooltip), then right-aligned the
 * state's primary button, its icon buttons, ••• and the close ×; line 2
 * is only the status line. While an action runs its button shows the
 * spinner and the others are disabled, from the click (`inflight`) and then
 * for as long as the core's state says so (`headerPlan`); the × never is.
 */
export function renderHeader(o: HeaderOptions) {
  const { row } = o;
  const plan = headerPlan(row, o.capabilities);
  const busy = o.inflight !== null || o.menuBusy;
  const off = plan.busy ?? null;
  const menuSpin = o.menuBusy || o.inflight === "remove" || row.state === "removing";

  return html`<header class="hd">
    <div class="l1">
      <nsb-agent-icon .agent=${row.agent}></nsb-agent-icon>
      <nsb-status-dot tone=${stateTone(row.state)} label=${row.state}></nsb-status-dot>
      <h3 title=${row.name}>${row.name}</h3>
      <div class="acts">
        ${labelled(plan.primary, o, true, busy)}
        ${plan.secondary ? labelled(plan.secondary, o, false, busy) : nothing}
        ${plan.icons.map((b) => iconAction(b, o, busy))}
        <nsb-menu class="more" label="Actions for ${row.name}" align="end" .items=${menuEntries(o)} @select=${(e: CustomEvent<{ value: string }>) => o.onMenu(e.detail.value as MenuAction)}>
          <nsb-icon-button slot="trigger" label=${off ?? "More actions"} kbd=${off ? "" : moreKey()} aria-busy=${menuSpin ? "true" : nothing} ?disabled=${busy || off !== null}
            >${menuSpin ? spinner() : barIcon("more")}</nsb-icon-button
          >
        </nsb-menu>
      </div>
      <nsb-icon-button class="x" label="Close details" kbd="Esc" @click=${o.onClose}>${barIcon("x")}</nsb-icon-button>
    </div>
    <div class="stl">
      ${statusLine(row, o.lastRun, o.now, o.phase).map(
        (p, i) => html`${i > 0 ? html`<span class="m" aria-hidden="true">·</span>` : nothing}<span class=${p.tone === "err" ? "e" : ""} title=${p.title ?? nothing}>${p.text}</span>`
      )}
    </div>
  </header>`;
}

export const headerStyles = css`
  .hd {
    flex: none;
    padding: 11px 10px 11px 16px;
    display: flex;
    flex-direction: column;
    gap: 4px;
    border-bottom: 1px solid var(--border);
  }
  .l1 {
    display: flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
  }
  .l1 nsb-agent-icon {
    --agent-icon: 22px;
  }
  .l1 nsb-status-dot {
    flex: none;
  }
  .l1 h3 {
    flex: 1 1 auto;
    margin: 0;
    font-size: var(--fs-lg);
    font-weight: 600;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
    min-width: 0;
  }
  .acts {
    flex: none;
    display: flex;
    align-items: center;
    gap: 2px;
    margin-left: 8px;
  }
  .acts nsb-button {
    flex: none;
    margin-right: 2px;
  }
  .acts nsb-button + nsb-button {
    margin-left: 4px;
  }
  .l1 .x {
    flex: none;
    margin-right: -4px;
  }
  .stl {
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-sm);
    color: var(--text-subtle);
    min-width: 0;
    white-space: nowrap;
  }
  .stl .e {
    color: var(--err);
  }
  .stl .m {
    color: var(--text-muted);
  }
`;
