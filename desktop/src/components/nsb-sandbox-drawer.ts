import { LitElement, css, html, nothing } from "lit";
import "@nanosandbox/ui/tabs";
import type { TabItem } from "@nanosandbox/ui/tabs";
import type { NsbMenu } from "@nanosandbox/ui/menu";
import { notify, type NotifyOptions } from "../notices";
import { errorText, notifyError } from "../errors";
import { boxSizing } from "../styles/shared";
import { sandboxBootPhase, sandboxFork, sandboxLastRun, sandboxRevealProject, snapshotCreate } from "../ipc/client";
import { modHeld } from "../keymap";
import { blocked, busyReason, endsWith, snapshotLost, snapshotted } from "../sandboxes";
import { sandboxEnvGet, sandboxRecreate } from "../ipc/env";
import { recreateBody, recreateLabel } from "../env-vars";
import type { RecreateKeeps } from "../ipc/bindings/RecreateKeeps";
import { sandboxMcpGet } from "../ipc/mcp";
import { sandboxSkillsGet } from "../ipc/skills";
import type { LastRun } from "../ipc/bindings/LastRun";
import type { MetricsEvent } from "../ipc/bindings/MetricsEvent";
import type { SandboxAction } from "../ipc/bindings/SandboxAction";
import type { SandboxMcpView } from "../ipc/bindings/SandboxMcpView";
import type { SandboxRow } from "../ipc/bindings/SandboxRow";
import type { SandboxSkillsView } from "../ipc/bindings/SandboxSkillsView";
import { visibleTabs, type DrawerTab } from "../drawer";
import { authStatus, onAuthChanged } from "../mcp-auth";
import { onCheckChanged } from "../mcp-check";
import { MCP_CHANGED_EVENT, type McpChangedDetail } from "../mcp-sync";
import { SKILLS_CHANGED_EVENT, type SkillsChangedDetail } from "../skills-sync";
import { mcpTab, skillsTab, type MenuAction, type TabStatus, type UsageSample } from "../sandbox-drawer";
import { requestConfirm } from "./confirm-dialog";
import { drawerStyles } from "./drawer.styles";
import { type BarIconName } from "./icons";
import { headerStyles, renderHeader } from "./sandbox-drawer-header";
import "./sandbox-drawer-overview";
import { shortId } from "./nsb-drawer-snapshots";
import "./nsb-drawer-env";
import "./nsb-drawer-files";
import "./nsb-drawer-logs";
import type { NsbDrawerLogs } from "./nsb-drawer-logs";
import "./nsb-drawer-snapshots";
import "./nsb-sandbox-mcp";
import "./nsb-sandbox-skills";

/** Detail of `nsb-open-terminal`: the sandbox to open a terminal in. */
export interface OpenTerminalDetail {
  name: string;
}

export interface SandboxActionDetail {
  name: string;
  action: SandboxAction;
}

/** Status-dot modifier class for a row state (the table's dots). */
export function dotClass(state: SandboxRow["state"]): string {
  switch (state) {
    case "running":
      return "";
    case "starting":
    case "paused":
    case "pausing":
    case "resuming":
    case "snapshotting":
    case "held":
    case "stopping":
    case "restarting":
    case "removing":
      return "w";
    case "error":
      return "e";
    case "stopped":
      return "i";
  }
}

export const ACTION_LABEL: Record<SandboxAction, string> = {
  stop: "Stop",
  kill: "Kill",
  pause: "Pause",
  resume: "Resume",
  restart: "Restart",
  remove: "Delete"
};

/** The in-flight wording of an action ("Restarting web"). */
export const ACTION_DOING: Record<SandboxAction, string> = {
  stop: "Stopping",
  kill: "Killing",
  pause: "Pausing",
  resume: "Resuming",
  restart: "Restarting",
  remove: "Deleting"
};

/** One table-row action button: a sandbox action, or opening its terminal. */
export interface ActionButton {
  action: SandboxAction | "open";
  label: string;
  /** Why it is unavailable (shown as its tooltip), if it is. */
  disabled: string | null;
  /** Its action is under way (the spinner in place of its icon). */
  busy?: boolean;
}

const OPEN: ActionButton = { action: "open", label: "Open terminal", disabled: null };

function needsCap(action: SandboxAction, capabilities: readonly string[], cap: string): ActionButton {
  const label = ACTION_LABEL[action];
  const ok = capabilities.includes(cap);
  return { action, label, disabled: ok ? null : `${label} needs a runtime with the \`${cap}\` capability` };
}

/** `buttons` while `action` is under way: its spinner, the others off and saying why. */
function during(action: SandboxAction, buttons: ActionButton[], why: string | null, overdue: boolean): ActionButton[] {
  return buttons.map((b) => (b.action === action ? { ...b, disabled: why, busy: true } : b.action === "kill" && overdue ? b : { ...b, disabled: why }));
}

/**
 * A table row's state actions (sketch 2 / 2a `.rowact`): pause and kill for a
 * running sandbox, kill while starting, resume and kill when paused,
 * restart and remove when stopped. While it is being paused or resumed the
 * same ones, off, with the spinner on the pressed one; while it stops,
 * restarts or is removed none, until the core says it takes too long
 * (`overdue`): then Kill. An action the runtime lacks is shown disabled
 * with the reason. (The drawer's header has its own set: `headerPlan` in
 * sandbox-drawer.ts.)
 */
export function primaryActions(row: SandboxRow, capabilities: readonly string[]): ActionButton[] {
  const kill: ActionButton = { action: "kill", label: ACTION_LABEL.kill, disabled: null };
  switch (row.state) {
    case "running":
      return [needsCap("pause", capabilities, "pause"), kill];
    case "starting":
      return [kill];
    case "snapshotting":
    case "held":
      return [{ ...needsCap("pause", capabilities, "pause"), disabled: blocked("pause", row) }, kill];
    case "paused":
      return [needsCap("resume", capabilities, "pause"), kill];
    case "stopped":
    case "error":
      return [needsCap("restart", capabilities, "restart"), { action: "remove", label: ACTION_LABEL.remove, disabled: null }];
    case "pausing":
      return during("pause", [needsCap("pause", capabilities, "pause"), kill], busyReason(row), row.overdue);
    case "resuming":
      return during("resume", [needsCap("resume", capabilities, "pause"), kill], busyReason(row), row.overdue);
    case "stopping":
    case "restarting":
      return row.overdue ? [kill] : [];
    case "removing":
      return [];
  }
}

/**
 * Row actions: open terminal (running, or starting: the pane then waits
 * for the boot and attaches once it runs), then the primary actions.
 */
export function rowActions(row: SandboxRow, capabilities: readonly string[]): ActionButton[] {
  const open = row.state === "running" || row.state === "starting" ? [OPEN] : snapshotted(row) ? [{ ...OPEN, disabled: blocked("open", row) }] : row.state === "pausing" ? [{ ...OPEN, disabled: busyReason(row) }] : [];
  return [...open, ...primaryActions(row, capabilities)];
}

/** The icon a table row shows for an action (sketch `.rowact`, icons.ts). */
export const ACTION_ICON: Record<SandboxAction | "open", BarIconName> = {
  open: "chevRight",
  stop: "stop",
  pause: "pause",
  resume: "play",
  restart: "refresh",
  kill: "x",
  remove: "x"
};

const SOURCE = "sandbox-drawer";

/** How often a starting sandbox's boot phase is read (ms). */
export const PHASE_POLL_MS = 1000;

/**
 * The Sandboxes detail drawer (sketch 2c / 2c′ / 2c″ / 2c‴): the header
 * (sandbox-drawer-header.ts: name, the state's actions, •••, ×; the status
 * line), the kit tabs (Overview · Logs · Files · Snapshots · Env · Skills ·
 * MCP; a tab the runtime or the agent can't serve is hidden; Skills and MCP
 * carry their count and a dot) and the shown tab. Overview is
 * `nsb-sandbox-overview`. No action bar: every action is in the header.
 * Esc closes it (`nsb-close`), ⌘. opens •••. Fires `nsb-action`,
 * `nsb-open-terminal`, `nsb-close`; tabs and Recreate fire `nsb-confirm`.
 */
export class NsbSandboxDrawer extends LitElement {
  static properties = {
    row: { attribute: false },
    metrics: { attribute: false },
    usage: { attribute: false },
    capabilities: { attribute: false },
    now: { type: Number },
    tab: {},
    logTail: { attribute: false },
    inflight: { attribute: false },
    menuBusy: { state: true },
    lastRun: { state: true },
    skillsView: { state: true },
    mcpView: { state: true },
    statusTick: { state: true },
    bootPhase: { state: true }
  };

  row: SandboxRow | null = null;
  metrics: MetricsEvent | null = null;
  /** The last 2 min of usage samples (kept by the page from its metrics). */
  usage: UsageSample[] = [];
  capabilities: string[] = [];
  now = Date.now();
  tab: DrawerTab = "overview";
  /** History lines the Logs tab starts with (`/logs n`); null = the default. */
  logTail: number | null = null;
  /** The action under way for this sandbox (set by the page while its promise is pending). */
  inflight: SandboxAction | null = null;
  /** A ••• action runs (Snapshot, Fork, Reveal folder). */
  menuBusy = false;
  /** The last run of a stopped sandbox (status line, Last run card). */
  lastRun: LastRun | null = null;
  skillsView: SandboxSkillsView | null = null;
  mcpView: SandboxMcpView | null = null;
  /** Bumped when a server's sign-in or check changes (the MCP dot reads them). */
  statusTick = 0;
  /** A starting sandbox's boot phase label (`sandbox_boot_phase`, read every second while it starts). */
  bootPhase: string | null = null;
  private phaseTimer: ReturnType<typeof setInterval> | null = null;

  /** A header action had the keyboard focus when this update began. */
  private heldFocus = false;

  /** The sandbox (and state) the views and last run were read for. */
  private readFor = "";
  private readonly cleanup: (() => void)[] = [];

  static styles = css`
    ${boxSizing}
    ${drawerStyles}
    ${headerStyles}
    :host {
      display: flex;
      flex-direction: column;
      min-height: 0;
      min-width: 0;
      background: var(--bg-surface);
    }
    nsb-tabs {
      padding: 0 10px;
    }
    .dbody {
      padding: 12px 16px;
      display: flex;
      flex-direction: column;
      gap: 14px;
      overflow: auto;
      min-height: 0;
      flex: 1;
    }
  `;

  private readonly onSkills = (e: Event): void => {
    const d = (e as CustomEvent<SkillsChangedDetail>).detail;
    if (this.row && (d.sandbox === null || d.sandbox === this.row.name)) void this.loadSkills(this.row.name);
  };

  private readonly onMcp = (e: Event): void => {
    const d = (e as CustomEvent<McpChangedDetail>).detail;
    if (this.row && (d.sandbox === null || d.sandbox === this.row.name)) void this.loadMcp(this.row.name);
  };

  private readonly onKey = (e: KeyboardEvent): void => {
    // ⌘. on macOS, Ctrl+Shift+. elsewhere (the app's modifier; locked in keymap.ts).
    if (e.code === "Period" && modHeld(e)) {
      e.preventDefault();
      void this.openMenu();
      return;
    }
    if (e.key !== "Escape" || e.defaultPrevented) return;
    // Esc inside a dialog or sheet closes that first (an open menu or list
    // takes its Esc itself: defaultPrevented).
    const inOverlay = e.composedPath().some((n) => n instanceof Element && (/^NSB-(DIALOG|SHEET)$/.test(n.tagName) || (n instanceof HTMLDialogElement && n.open)));
    if (inOverlay) return;
    // A kit tooltip that shows takes the Esc on the document, after this
    // listener: decide once the event has gone everywhere.
    setTimeout(() => {
      if (!e.defaultPrevented) this.close();
    }, 0);
  };

  connectedCallback(): void {
    super.connectedCallback();
    window.addEventListener(SKILLS_CHANGED_EVENT, this.onSkills);
    window.addEventListener(MCP_CHANGED_EVENT, this.onMcp);
    this.cleanup.push(onAuthChanged(() => this.statusTick++), onCheckChanged(() => this.statusTick++));
    this.addEventListener("keydown", this.onKey);
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    window.removeEventListener(SKILLS_CHANGED_EVENT, this.onSkills);
    window.removeEventListener(MCP_CHANGED_EVENT, this.onMcp);
    this.cleanup.splice(0).forEach((f) => f());
    this.removeEventListener("keydown", this.onKey);
    this.readFor = "";
    this.stopPhase();
  }

  /** Read the boot phase now and every second while `name` starts. */
  private followPhase(name: string): void {
    this.stopPhase();
    const read = async () => {
      try {
        const phase = await sandboxBootPhase(name);
        if (this.row?.name === name && this.row.state === "starting") this.bootPhase = phase;
      } catch (err) {
        console.warn(`nanosb: could not read the boot phase of ${name}: ${errorText(err)}`);
      }
    };
    void read();
    this.phaseTimer = setInterval(() => void read(), PHASE_POLL_MS);
  }

  /** The header button that had the focus before this update went away or off: the × (always on) takes it. */
  protected updated(): void {
    if (!this.heldFocus) return;
    this.heldFocus = false;
    const at = this.focusedAction();
    if (!at || at.disabled) this.focusClose();
  }

  /** The header action with the keyboard focus, if any. */
  private focusedAction(): (HTMLElement & { disabled?: boolean }) | null {
    return this.hasUpdated ? this.renderRoot.querySelector<HTMLElement>(".hd .acts :is(nsb-button, nsb-icon-button):focus-within") : null;
  }

  /** Focus the header's × (Close details). */
  focusClose(): void {
    this.renderRoot.querySelector<HTMLElement>("nsb-icon-button.x")?.focus();
  }

  private stopPhase(): void {
    if (this.phaseTimer) clearInterval(this.phaseTimer);
    this.phaseTimer = null;
    this.bootPhase = null;
  }

  private has(cap: string): boolean {
    return this.capabilities.includes(cap);
  }

  protected willUpdate(): void {
    this.heldFocus = this.focusedAction() !== null;
    const row = this.row;
    if (row) {
      const key = `${row.name}\n${row.state}`;
      if (key !== this.readFor) {
        const sameName = this.readFor.split("\n")[0] === row.name;
        this.readFor = key;
        this.lastRun = null;
        if (row.state === "stopped" || row.state === "error") void this.loadLastRun(row.name);
        if (row.state === "starting") this.followPhase(row.name);
        else this.stopPhase();
        if (!sameName) {
          // A ••• action of the sandbox shown before does not busy this one.
          this.menuBusy = false;
          this.skillsView = null;
          this.mcpView = null;
          void this.loadSkills(row.name);
          void this.loadMcp(row.name);
        }
      }
    }
    // A tab the runtime or the agent cannot serve falls back to Overview.
    if (!this.tabs().some((t) => t.value === this.tab)) this.tab = "overview";
  }

  private async loadLastRun(name: string): Promise<void> {
    try {
      const r = await sandboxLastRun(name);
      if (this.row?.name === name && (this.row.state === "stopped" || this.row.state === "error")) this.lastRun = r;
    } catch (err) {
      console.warn(`nanosb: could not read the last run of ${name}: ${errorText(err)}`);
    }
  }

  private async loadSkills(name: string): Promise<void> {
    try {
      const v = await sandboxSkillsGet(name);
      if (this.row?.name === name) this.skillsView = v;
    } catch (err) {
      console.warn(`nanosb: could not read the skills of ${name}: ${errorText(err)}`);
    }
  }

  private async loadMcp(name: string): Promise<void> {
    try {
      const v = await sandboxMcpGet(name);
      if (this.row?.name === name) this.mcpView = v;
    } catch (err) {
      console.warn(`nanosb: could not read the MCP servers of ${name}: ${errorText(err)}`);
    }
  }

  /** The Skills and MCP tabs' count, dot and visibility. */
  tabStatus(): { skills: TabStatus; mcp: TabStatus } {
    void this.statusTick;
    return { skills: skillsTab(this.skillsView), mcp: mcpTab(this.mcpView, authStatus) };
  }

  /** The tabs shown: the runtime's capabilities, then the agent's (Skills, MCP). */
  private tabs(): TabItem[] {
    const st = this.tabStatus();
    return visibleTabs(this.capabilities).flatMap((t): TabItem[] => {
      const s = t.key === "skills" ? st.skills : t.key === "mcp" ? st.mcp : null;
      if (s?.hidden) return [];
      return [{ value: t.key, label: t.label, ...(s && s.count !== undefined ? { count: s.count } : {}), ...(s?.dot ? { dot: true, dotLabel: s.dotLabel } : {}) }];
    });
  }

  /** `/logs n`: show the Logs tab, starting with the last `tail` lines. */
  async showLogs(tail: number): Promise<void> {
    const already = this.tab === "logs";
    this.logTail = tail;
    this.tab = "logs";
    await this.updateComplete;
    // A Logs tab already showing keeps its stream: start it over with the new tail.
    if (already) this.renderRoot.querySelector<NsbDrawerLogs>("nsb-drawer-logs")?.restart();
  }

  /** ⌘.: open the ••• menu. */
  async openMenu(): Promise<void> {
    await this.renderRoot.querySelector<NsbMenu>("nsb-menu.more")?.show();
  }

  private emit(action: SandboxAction) {
    if (!this.row) return;
    this.dispatchEvent(
      new CustomEvent<SandboxActionDetail>("nsb-action", {
        detail: { name: this.row.name, action },
        bubbles: true,
        composed: true
      })
    );
  }

  private openTerminal(name: string) {
    this.dispatchEvent(new CustomEvent<OpenTerminalDetail>("nsb-open-terminal", { detail: { name }, bubbles: true, composed: true }));
  }

  private close(): void {
    this.dispatchEvent(new CustomEvent("nsb-close", { bubbles: true, composed: true }));
  }

  /** Run a ••• action and notify its outcome (`doing` titles a failure). */
  private async act(doing: string, fn: () => Promise<NotifyOptions | null>): Promise<void> {
    const name = this.row?.name;
    this.menuBusy = true;
    try {
      const n = await fn();
      if (n) notify(n);
    } catch (err) {
      notifyError(doing, err, { source: SOURCE });
    } finally {
      if (this.row?.name === name) this.menuBusy = false;
    }
  }

  private onMenu(value: MenuAction): void {
    const row = this.row;
    if (!row) return;
    const name = row.name;
    switch (value) {
      case "snapshot":
        void this.act(`Could not snapshot ${name}`, async () => ({
          tone: "success",
          title: `Snapshot ${shortId((await snapshotCreate(name)).id)} created`,
          detail: "See the Snapshots tab.",
          source: SOURCE
        }));
        return;
      case "fork":
        void this.act(`Could not fork ${name}`, async () => ({
          tone: "success",
          title: `Forked into ${await sandboxFork(name)}`,
          detail: "The fork is stopped.",
          source: SOURCE
        }));
        return;
      case "recreate":
        void this.askRecreate(name);
        return;
      case "copy":
        void this.act("Could not copy the name", async () => {
          await navigator.clipboard.writeText(name);
          return { tone: "success", title: "Name copied", source: SOURCE };
        });
        return;
      case "reveal":
        void this.act(`Could not show the folder of ${name}`, async () => {
          await sandboxRevealProject(name);
          return null;
        });
        return;
      case "remove":
        this.emit("remove");
        return;
    }
  }

  /** Recreate's confirm, once it is known what a recreate keeps. */
  private async askRecreate(name: string): Promise<void> {
    let keeps: RecreateKeeps | null;
    try {
      const env = await sandboxEnvGet(name);
      if (env.recreate_blocked !== null) throw env.recreate_blocked;
      keeps = env.recreate_keeps;
    } catch (err) {
      notifyError(`Could not recreate ${name}`, err, { source: SOURCE });
      return;
    }
    if (this.row?.name !== name) return;
    requestConfirm(this, {
      title: `Recreate ${name}?`,
      body: `${recreateBody(keeps)}${snapshotLost(this.row)}`,
      ends: endsWith(this.row),
      label: recreateLabel(keeps),
      stay: true,
      run: async () => {
        // ••• shows the spinner while it runs, as the other menu actions.
        this.menuBusy = true;
        try {
          await sandboxRecreate(name, keeps?.loses ?? null);
          notify({ tone: "success", title: `Recreating ${name}`, source: SOURCE });
        } finally {
          if (this.row?.name === name) this.menuBusy = false;
        }
      }
    });
  }

  private canRecreate(): boolean {
    return this.skillsView?.can_recreate === true || this.mcpView?.can_recreate === true;
  }

  private renderTab(row: SandboxRow) {
    switch (this.tab) {
      case "overview":
        return html`<nsb-sandbox-overview
          .row=${row}
          .metrics=${this.metrics}
          .usage=${this.usage}
          .lastRun=${this.lastRun}
          .now=${this.now}
          .logsTab=${this.has("logs")}
          @nsb-open-logs=${() => (this.tab = "logs")}
        ></nsb-sandbox-overview>`;
      case "logs":
        return html`<nsb-drawer-logs .sandbox=${row.name} .tail=${this.logTail}></nsb-drawer-logs>`;
      case "files":
        return html`<nsb-drawer-files .sandbox=${row.name} .capabilities=${this.capabilities} .blocked=${row.state === "paused" || row.state === "held" || busyReason(row) ? blocked("guest", row) : null}></nsb-drawer-files>`;
      case "snapshots":
        return html`<nsb-drawer-snapshots .sandbox=${row.name} .state=${row.state} .now=${this.now}></nsb-drawer-snapshots>`;
      case "env":
        return html`<nsb-drawer-env .sandbox=${row.name}></nsb-drawer-env>`;
      case "skills":
        return html`<nsb-sandbox-skills variant="drawer" .sandbox=${row.name} .status=${row.state} .ends=${row.ends_with_run} .acting=${busyReason(row)}></nsb-sandbox-skills>`;
      case "mcp":
        return html`<nsb-sandbox-mcp variant="drawer" .sandbox=${row.name} .status=${row.state} .ends=${row.ends_with_run} .acting=${busyReason(row)}></nsb-sandbox-mcp>`;
    }
  }

  render() {
    const row = this.row;
    if (!row) return nothing;
    return html`
      ${renderHeader({
        row,
        capabilities: this.capabilities,
        now: this.now,
        lastRun: this.lastRun,
        phase: this.bootPhase,
        inflight: this.inflight,
        menuBusy: this.menuBusy,
        canRecreate: this.canRecreate(),
        onAction: (a) => this.emit(a),
        onOpen: () => this.openTerminal(row.name),
        // The Logs tab follows the end of the log.
        onShowLog: () => (this.tab = "logs"),
        onMenu: (v) => this.onMenu(v),
        onClose: () => this.close()
      })}
      <nsb-tabs compact label="${row.name} details" .tabs=${this.tabs()} .value=${this.tab} @change=${(e: CustomEvent<{ value: string }>) => (this.tab = e.detail.value as DrawerTab)}></nsb-tabs>
      <div class="dbody" role="tabpanel" aria-label=${this.tabs().find((t) => t.value === this.tab)?.label ?? ""}>${this.renderTab(row)}</div>
    `;
  }
}

customElements.define("nsb-sandbox-drawer", NsbSandboxDrawer);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-sandbox-drawer": NsbSandboxDrawer;
  }
}
