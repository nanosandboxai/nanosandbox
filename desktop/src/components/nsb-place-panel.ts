import { LitElement, css, html, nothing } from "lit";
import { repeat } from "lit/directives/repeat.js";
import type { MenuEntry } from "@nanosandbox/ui/menu";
import type { AddOnAct } from "../ipc/bindings/AddOnAct";
import type { AddOnGivenFile } from "../ipc/bindings/AddOnGivenFile";
import type { AddOnHasKind } from "../ipc/bindings/AddOnHasKind";
import type { AddOnLook } from "../ipc/bindings/AddOnLook";
import type { AddOnRepository } from "../ipc/bindings/AddOnRepository";
import type { AddOnSeen } from "../ipc/bindings/AddOnSeen";
import type { AgentSession } from "../ipc/bindings/AgentSession";
import { addonForget, addonLook } from "../ipc/client";
import { agentName } from "../mcp";
import { OUTPUTS_SHOWN, outputName, type OutputFile } from "../changed-files";
import { CANT_OPEN, DELETE_TITLE, NO_SESSIONS, PANEL_SESSIONS, deleteBody, shownSessions } from "../conversations";
import { fileSize } from "../drawer";
import { errorText, notifyError } from "../errors";
import { bytes, duration } from "../format";
import { notify } from "../notices";
import { whenText } from "../sandbox-drawer";
import { placeState, type PlaceActDetail, type PlaceChange, type PlaceConversationDetail, type PlaceDiffDetail, type PlaceOpenDetail, type PlaceRow } from "../places";
import { renderConfirmDialog, type Confirm } from "./confirm-dialog";
import { barIcon, kitIcon, whereIconStyles, whereMark, type BarIconName } from "./icons";
import { filesCount, prButtons, repositoryTotals } from "./nsb-place-changes";
import { NARROW_PANEL, factLine, factStyles, idLine, outputRow, panelBarButton, panelHead, panelMeters, repositoryRow, rowStyles, sessionRow, type PanelAction } from "./panel-parts";
import { wsDrawerStyles } from "./ws-drawer.styles";
import "./nsb-place-changes";
import "./nsb-place-pr-dialog";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/chip";
import "@nanosandbox/ui/disclosure";
import "@nanosandbox/ui/icon-button";
import "@nanosandbox/ui/sheet";
import "@nanosandbox/ui/skeleton";

/** How often the times are counted again. */
const TICK_MS = 15_000;
/** How often a section is read again. Each read runs a program in the sandbox. */
const READ_MS = 60_000;
const USAGE_MS = 30_000;
const SOURCE = "workspace-drawer";
const WHILE_IT_RUNS = "Shown while the sandbox runs.";

/** What the panel reads. */
const PARTS = ["sessions", "outputs", "artifacts", "gets", "changes", "usage"] as const;
type Part = (typeof PARTS)[number];
type Seen<K extends Part> = Extract<AddOnSeen, { is: K }>;
interface Read {
  seen: AddOnSeen | null;
  error: string | null;
  at: number;
}

/** The title's icons, as this computer's sandboxes have them; one the add-on does not offer now is left out. */
const ACTIONS: readonly { act: AddOnAct; label: string; icon: BarIconName }[] = [
  { act: "start", label: "Start", icon: "play" },
  { act: "resume", label: "Resume", icon: "play" },
  { act: "pause", label: "Pause", icon: "pause" },
  { act: "restart", label: "Restart", icon: "reset" },
  { act: "stop", label: "Stop", icon: "stop" },
  { act: "remove", label: "Delete", icon: "trash" }
];

/** The lines of Details, in the order of this computer's; others of the add-on come after. */
const FACTS = ["Runs in", "Project", "Repositories", "Agent", "Size", "Started", "Ends", "Volumes", "Image"];

/** In hours and minutes, and at what time. */
export function endsText(ends: number, now: number): string {
  const minutes = Math.floor((ends - now) / 60_000);
  if (minutes < 1) return "now";
  const at = new Date(ends).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
  const hours = Math.floor(minutes / 60);
  return `in ${hours > 0 ? `${hours}h ` : ""}${minutes % 60}m (${at})`;
}

/**
 * The Workspace's side panel for a sandbox in one of the add-on's places:
 * the panel of this computer's sandboxes (`nsb-ws-drawer`), from the same
 * parts and in the same order, with what the add-on reads. Fires
 * `nsb-place-act` (PlaceActDetail), `nsb-place-open` (PlaceOpenDetail),
 * `nsb-place-diff` (PlaceDiffDetail, from its Changes screen),
 * `nsb-place-conversation` (PlaceConversationDetail) and `nsb-open-sandbox`.
 */
export class NsbPlacePanel extends LitElement {
  static properties = {
    row: { attribute: false },
    busy: { attribute: false },
    width: { type: Number },
    active: { type: Boolean },
    change: { attribute: false },
    now: { state: true },
    reads: { state: true },
    allSessions: { state: true },
    allOutputs: { state: true },
    env: { state: true },
    screen: { state: true },
    confirm: { state: true },
    pr: { state: true }
  };

  row: PlaceRow | null = null;
  /** What was asked of it, until the answer. */
  busy: AddOnAct | null = null;
  width = NARROW_PANEL;
  /** It is on screen. */
  active = true;
  /** The changed file whose diff shows beside it. */
  change: PlaceChange | null = null;
  now = Date.now();
  reads: Partial<Record<Part, Read>> = {};
  allSessions = false;
  allOutputs = false;
  env = false;
  /** The Changes screen in place of the sections: of one repository, or of all. */
  screen: { repository: string | null } | null = null;
  confirm: Confirm | null = null;
  /** The repository that a pull request is made of. */
  pr: string | null = null;
  private timer: ReturnType<typeof setInterval> | null = null;
  private readonly reading = new Set<string>();

  static styles = [
    wsDrawerStyles,
    rowStyles,
    factStyles,
    whereIconStyles,
    css`
      .body > nsb-disclosure,
      .files {
        flex: none;
      }
      .nm {
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
        color: var(--text);
        font: var(--fs-sm) var(--mono);
      }
      button.nm {
        display: block;
        max-width: 100%;
        padding: 0;
        border: 0;
        background: transparent;
        text-align: left;
        cursor: pointer;
      }
      button.nm:hover {
        text-decoration: underline;
        text-underline-offset: 3px;
      }
      button.nm:focus-visible {
        outline: 1px solid var(--border-focus);
        outline-offset: 2px;
        border-radius: var(--radius-xs);
      }
      .share {
        flex: none;
        display: inline-flex;
        gap: 6px;
        margin-left: 8px;
      }
      .m.state {
        color: var(--accent-ink);
        white-space: normal;
      }
      .body .note {
        padding: 5px 0;
      }
      .problem {
        padding: 0 14px;
        color: var(--err);
      }
    `
  ];

  connectedCallback(): void {
    super.connectedCallback();
    this.timer = setInterval(() => {
      this.now = Date.now();
      this.readDue();
    }, TICK_MS);
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    if (this.timer) clearInterval(this.timer);
    this.timer = null;
  }

  protected willUpdate(changed: Map<PropertyKey, unknown>): void {
    if (!changed.has("row")) return;
    this.now = Date.now();
    const before = changed.get("row") as PlaceRow | null | undefined;
    if (before && before.key !== this.row?.key) {
      this.reads = {};
      this.allSessions = this.allOutputs = this.env = false;
      this.confirm = null;
      this.screen = null;
      this.pr = null;
    }
  }

  protected updated(changed: Map<PropertyKey, unknown>): void {
    if (changed.has("row") || changed.has("active")) this.readDue();
  }

  // ── reads ───────────────────────────────────────────────────────────────

  private can(act: AddOnAct): boolean {
    return this.row?.box.can.includes(act) ?? false;
  }

  /** Read what is offered and was not read for a while. */
  private readDue(): void {
    if (!this.active || !this.isConnected || document.visibilityState === "hidden") return;
    for (const part of PARTS) {
      const last = this.reads[part];
      if (this.can(part) && (!last || Date.now() - last.at >= (part === "usage" ? USAGE_MS : READ_MS))) void this.read(part);
    }
  }

  private async read(part: Part): Promise<void> {
    const row = this.row;
    if (!row) return;
    const id = `${row.key} ${part}`;
    if (this.reading.has(id)) return;
    this.reading.add(id);
    let seen: AddOnSeen | null = null;
    let error: string | null = null;
    try {
      seen = await addonLook(row.place.id, row.box.id, { do: part });
    } catch (err) {
      error = errorText(err);
    } finally {
      this.reading.delete(id);
    }
    if (this.row?.key !== row.key) return;
    // The last good answer stays under an error.
    this.reads = { ...this.reads, [part]: { seen: seen ?? this.reads[part]?.seen ?? null, error, at: Date.now() } };
  }

  private seen<K extends Part>(part: K): Seen<K> | null {
    const seen = this.reads[part]?.seen;
    return seen?.is === part ? (seen as Seen<K>) : null;
  }

  // ── what is asked ───────────────────────────────────────────────────────

  private fire<T>(name: string, detail: T): void {
    this.dispatchEvent(new CustomEvent<T>(name, { detail, bubbles: true, composed: true }));
  }

  private act(act: AddOnAct): void {
    if (this.row) this.fire<PlaceActDetail>("nsb-place-act", { row: this.row, act });
  }

  private open(view: PlaceOpenDetail["view"], file: PlaceOpenDetail["file"] = null): void {
    if (this.row) this.fire<PlaceOpenDetail>("nsb-place-open", { row: this.row, view, file });
  }

  private openFile(path: string): void {
    this.open("files", { title: path, look: { do: "file", path } satisfies AddOnLook });
  }

  /** List the changed files, of one repository or of all, as they are now. */
  private openChanges(repository: string | null): void {
    this.screen = { repository };
    void this.read("changes");
  }

  private showDiff(change: PlaceChange | null): void {
    if (this.row) this.fire<PlaceDiffDetail>("nsb-place-diff", { row: this.row, change, refocus: change === null });
  }

  /** The keyboard goes to the row of a file whose diff was closed. */
  focusFile(at: PlaceChange): void {
    this.renderRoot.querySelector("nsb-place-changes")?.focusFile(at);
  }

  private converse(session: AgentSession | null): void {
    if (this.row) this.fire<PlaceConversationDetail>("nsb-place-conversation", { row: this.row, session });
  }

  private async copy(text: string): Promise<void> {
    try {
      await navigator.clipboard.writeText(text);
      notify({ tone: "success", title: `Copied ${text}`, source: SOURCE });
    } catch (err) {
      notifyError("Could not copy it", err, { source: SOURCE });
    }
  }

  private run(value: string): void {
    const row = this.row;
    if (!row) return;
    if (value === "copy") void this.copy(row.box.name);
    else if (value === "sandboxes") this.fire("nsb-open-sandbox", row.key);
    else this.act(value as AddOnAct);
  }

  private askDelete(s: AgentSession): void {
    const { place, box } = this.row!;
    const agent = box.agent ?? "";
    this.confirm = {
      title: DELETE_TITLE,
      body: deleteBody(s.title, agentName(agent), agent),
      label: "Delete",
      run: async () => {
        try {
          await addonForget(place.id, box.id, s.id);
          notify({ tone: "success", title: "Conversation deleted", detail: s.title, source: SOURCE });
        } catch (err) {
          notifyError("Could not delete the conversation", err, { source: SOURCE });
        }
        void this.read("sessions");
      }
    };
  }

  // ── render ──────────────────────────────────────────────────────────────

  private renderHead(row: PlaceRow) {
    const { place, box } = row;
    const state = placeState(row);
    const actions: PanelAction[] = ACTIONS.filter(({ act }) => box.can.includes(act)).map(({ act, label, icon }) => ({
      value: act,
      label,
      icon,
      off: this.busy !== null && this.busy !== act ? "It is busy" : null,
      busy: this.busy === act
    }));
    const more: MenuEntry[] = [
      ...(this.can("extend") ? [{ value: "extend", label: "Add 1 hour", icon: kitIcon("plus") }] : []),
      ...(this.can("page") ? [{ value: "page", label: "Open web page", icon: kitIcon("open") }] : [])
    ];
    const menu: MenuEntry[] = [
      ...more,
      ...(more.length > 0 ? [{ separator: true } as const] : []),
      { value: "sandboxes", label: "Open in Sandboxes", icon: kitIcon("open") },
      { value: "copy", label: "Copy name", icon: kitIcon("copy") }
    ];
    return panelHead({
      width: this.width,
      agent: box.agent,
      tone: ({ "": "ok", w: "warn", i: "idle", e: "error" } as const)[state.dot],
      state: state.text,
      name: box.name,
      sandbox: box.name,
      actions,
      menu,
      run: (value) => this.run(value),
      where: html`${box.project ? html`<span class="proj">${box.project}</span><span aria-hidden="true">·</span>` : nothing}
        <nsb-chip title="Runs in ${place.name}">${place.name}</nsb-chip>
        ${box.branch ? html`<nsb-chip tone="info" title=${box.branch}>⎇ ${box.branch}</nsb-chip>` : nothing}
        ${state.text === "running" ? nothing : html`<span class="up">${state.text}</span>`}`,
      meters: this.renderMeters()
    });
  }

  private renderMeters() {
    const u = this.can("usage") ? this.seen("usage") : null;
    const cpu = u ? Math.round((u.cpus / (u.of_cpus || 1)) * 100) : null;
    return panelMeters(
      { text: cpu === null ? "—" : `${cpu} %`, title: null, pct: cpu ?? 0 },
      { text: u ? (u.of_memory ? `${bytes(u.memory)} / ${bytes(u.of_memory)}` : bytes(u.memory)) : "—", title: null, pct: u?.of_memory ? (u.memory / u.of_memory) * 100 : 0 }
    );
  }

  /** What stands in a section instead of its rows: why there are none, or that they are being read. */
  private missing(part: Part) {
    const read = this.reads[part];
    if (read?.error) return html`<p class="note" role="alert">${read.error}</p>`;
    if (read?.seen) return null;
    if (!this.can(part)) return html`<p class="note">${WHILE_IT_RUNS}</p>`;
    return html`<div aria-busy="true" aria-label="Reading"><nsb-skeleton style="width:60%"></nsb-skeleton></div>`;
  }

  private refresh(part: Part, what: string) {
    return this.can(part)
      ? html`<nsb-icon-button class="refresh" slot="actions" label="Refresh ${what}" tip="Refresh" @click=${() => void this.read(part)}>${barIcon("refresh")}</nsb-icon-button>`
      : nothing;
  }

  private renderSessions(row: PlaceRow) {
    if (row.box.agent === null) return nothing;
    const seen = this.seen("sessions");
    const list = seen?.sessions ?? [];
    const live = this.can("terminal");
    const body = () => {
      const missing = this.missing("sessions");
      if (missing && !seen) return missing;
      if (!seen?.supported) return html`<p class="note">${CANT_OPEN}</p>`;
      if (list.length === 0) return html`${missing}<p class="note">${NO_SESSIONS}</p>`;
      return html`${missing}
        <div class="rows">
          ${repeat(
            shownSessions(list, this.allSessions),
            (s) => s.id,
            (s) =>
              sessionRow({
                pane: row.box.name,
                session: s,
                now: this.now,
                open: live ? null : "Its terminal can't be opened now",
                attach: () => this.converse(s),
                remove: seen.can_delete ? { off: this.can("sessions") ? null : WHILE_IT_RUNS, run: () => this.askDelete(s) } : null
              })
          )}
        </div>
        ${list.length > PANEL_SESSIONS ? html`<nsb-button size="sm" variant="text" @click=${() => (this.allSessions = !this.allSessions)}>${this.allSessions ? "Show fewer" : "Show all"}</nsb-button>` : nothing}`;
    };
    return html`<nsb-disclosure class="sessions" quiet heading="Sessions" .count=${seen?.supported ? list.length : ""} persist="panel.sessions">${kitIcon("chat", "icon")}
      ${seen?.supported && live ? html`<nsb-icon-button class="new" slot="actions" label="New conversation" tip="New" @click=${() => this.converse(null)}>${barIcon("plus")}</nsb-icon-button>` : nothing}
      ${this.refresh("sessions", "conversations")} ${body()}
    </nsb-disclosure>`;
  }

  /** Skills or servers: what it has. They are chosen on its page. */
  private renderGets(kind: AddOnHasKind, heading: string, icon: "book" | "plug", persist: string, none: string) {
    const entries = this.seen("gets")?.entries.filter((e) => e.kind === kind) ?? [];
    const missing = this.missing("gets");
    return html`<nsb-disclosure class=${kind} quiet heading=${heading} .count=${entries.length} persist=${persist}>${kitIcon(icon, "icon")}
      ${this.renderChange(heading)} ${missing}
      ${entries.length > 0 ? html`<div class="rows">${entries.map((e) => this.renderEntry(e))}</div>` : missing ? nothing : html`<p class="note">${none}</p>`}
    </nsb-disclosure>`;
  }

  private renderEntry(e: Seen<"gets">["entries"][number]) {
    return html`<div class="it" data-id=${e.id}>
      <span class="lab"><span class="nm" title=${e.about ?? e.name}>${e.name}</span>${e.state ? html`<span class="m state">${e.state}</span>` : nothing}</span>
      ${e.secret ? html`<nsb-chip>secret</nsb-chip>` : nothing}
    </div>`;
  }

  private renderChange(what: string) {
    return this.can("page") ? html`<nsb-button class="change" slot="actions" size="sm" variant="ghost" title="${what} of this sandbox are changed on its page" @click=${() => this.act("page")}>Change</nsb-button>` : nothing;
  }

  private renderArtifacts() {
    const files = this.seen("artifacts")?.files ?? [];
    const missing = this.missing("artifacts");
    const row = (f: AddOnGivenFile) => {
      const name = f.path.slice(f.path.lastIndexOf("/") + 1);
      const about = [f.size === null ? "" : fileSize(f.size), f.updated_ms === null ? "" : whenText(f.updated_ms, this.now)].filter(Boolean).join(", ");
      return html`<div class="it" data-name=${name}><span class="lab"><button class="nm" title=${f.path} ?disabled=${!this.can("files")} @click=${() => this.openFile(f.path)}>${name}</button><span class="m">${about}</span></span></div>`;
    };
    return html`<nsb-disclosure class="artifacts" quiet heading="Artifacts" .count=${files.length} persist="panel.artifacts">${kitIcon("file", "icon")}
      ${this.renderChange("Artifacts")} ${missing}
      ${files.length > 0 ? html`<div class="rows">${files.map(row)}</div>` : missing ? nothing : html`<p class="note">Nothing yet.</p>`}
    </nsb-disclosure>`;
  }

  private renderOutputs() {
    const files = this.seen("outputs")?.files ?? [];
    const error = this.reads.outputs?.error;
    if (files.length === 0 && !error) return nothing;
    const all: OutputFile[] = files.map((f) => ({ repo: "", path: f.path, status: "A", changed_ms: f.updated_ms }));
    const shown = this.allOutputs ? all : all.slice(0, OUTPUTS_SHOWN);
    const more = all.length - shown.length;
    return html`<section class="files outs" aria-label="Outputs">
      <nsb-disclosure quiet heading="Outputs" .count=${all.length} persist="panel.outputs">${kitIcon("file", "icon")}
        ${this.refresh("outputs", "outputs")} ${error ? html`<p class="note" role="alert">${error}</p>` : nothing}
        <div class="list">${shown.map((o) => outputRow({ ...o, ...outputName(o.path, all), on: false, open: () => this.can("files") && this.openFile(o.path) }, nothing))}</div>
        ${more > 0 ? html`<button class="more" @click=${() => (this.allOutputs = true)}>Show more (${more})</button>` : nothing}
      </nsb-disclosure>
    </section>`;
  }

  private renderRepository(r: AddOnRepository) {
    const name = r.path.slice(r.path.lastIndexOf("/") + 1) || r.path;
    return html`<div class="group">${repositoryRow({ width: this.width, name, title: [r.branch, `${filesCount(r)} changed`].filter(Boolean).join(" · "), on: null, ...repositoryTotals(r), open: () => this.openChanges(r.path) }, prButtons(r, this.can("pull_request") && !r.pull_request ? () => (this.pr = r.path) : null))}</div>`;
  }

  private renderChanges() {
    const seen = this.seen("changes");
    const changed = seen?.repositories.filter((r) => r.files.length > 0) ?? [];
    const error = this.reads.changes?.error;
    if (changed.length === 0 && !error) {
      return seen && this.seen("outputs")?.files.length === 0 ? html`<section class="files"><p class="note">No changes yet.</p></section>` : nothing;
    }
    return html`<section class="files chgs" aria-label="Changes">
      <nsb-disclosure quiet heading="Changes" .count=${changed.length} persist="panel.changes">${kitIcon("pr", "icon")}
        ${this.refresh("changes", "changes")} ${error ? html`<p class="note" role="alert">${error}</p>` : nothing} ${changed.map((r) => this.renderRepository(r))}
      </nsb-disclosure>
    </section>`;
  }

  /** The Changes screen, when it is open. */
  private renderScreen() {
    if (!this.screen) return nothing;
    return html`<nsb-place-changes
      .repositories=${this.seen("changes")?.repositories ?? null}
      .repository=${this.screen.repository}
      .note=${this.missing("changes")}
      .can=${this.can("changes")}
      .open=${this.change}
      .canPr=${this.can("pull_request")}
      .active=${this.active && !this.env && this.confirm === null && this.pr === null}
      @nsb-back=${() => (this.screen = null)}
      @nsb-refresh=${() => void this.read("changes")}
      @nsb-create-pr=${(e: CustomEvent<string>) => (this.pr = e.detail)}
      @nsb-change=${(e: CustomEvent<PlaceChange | null>) => this.showDiff(e.detail)}
    ></nsb-place-changes>`;
  }

  private renderDetails({ place, box }: PlaceRow) {
    const over = box.state === "stopped" || box.state === "error";
    const up = box.started_ms !== null && box.state === "running" ? ` · up ${duration(this.now - box.started_ms)}` : "";
    const facts: { label: string; value: unknown }[] = [
      { label: "Runs in", value: whereMark("cloud", place.name) },
      { label: "Project", value: box.project },
      { label: "Agent", value: box.agent },
      { label: "Started", value: box.started_ms === null ? null : `${whenText(box.started_ms, this.now)}${up}` },
      { label: "Ends", value: box.ends_ms === null || over ? null : endsText(box.ends_ms, this.now) },
      ...box.facts
    ];
    const at = (label: string) => (FACTS.includes(label) ? FACTS.indexOf(label) : FACTS.length);
    facts.sort((a, b) => at(a.label) - at(b.label));
    return html`<nsb-disclosure class="details" quiet heading="Details" .open=${false} persist="panel.details">${kitIcon("info", "icon")}
      <dl aria-label="Details">${facts.map((f) => factLine(f.label, f.value))} ${idLine(box.id, () => void this.copy(box.id))}</dl>
    </nsb-disclosure>`;
  }

  private renderEnv({ box }: PlaceRow) {
    const entries = this.seen("gets")?.entries.filter((e) => e.kind === "variable") ?? [];
    return html`<nsb-sheet class="env" heading="Environment" sub="${box.name} · its variables are changed on its page" .open=${this.env} @close=${(e: Event) => e.target === e.currentTarget && (this.env = false)}>
      ${entries.length > 0 ? html`<div class="rows">${entries.map((e) => this.renderEntry(e))}</div>` : (this.missing("gets") ?? html`<p class="note">No variables were given to this sandbox.</p>`)}
      ${this.can("page") ? html`<nsb-button size="sm" @click=${() => this.act("page")}>Open web page</nsb-button>` : nothing}
    </nsb-sheet>`;
  }

  render() {
    const row = this.row;
    if (!row) return nothing;
    const { box } = row;
    return html`${this.renderHead(row)} ${box.problem ? html`<p class="note problem" role="alert">${box.problem}</p>` : box.note ? html`<p class="note" style="padding: 0 14px">${box.note}</p>` : nothing}
      ${this.renderScreen()}
      <div class="body" ?hidden=${this.screen !== null}>
        ${this.renderDetails(row)} ${this.renderSessions(row)} ${this.renderGets("skill", "Skills", "book", "panel.skills", "No skills in this sandbox.")}
        ${this.renderGets("mcp", "MCP servers", "plug", "panel.mcp", "No MCP servers in this sandbox.")} ${this.renderArtifacts()} ${this.renderOutputs()} ${this.renderChanges()}
      </div>
      <div class="bar ${this.width < NARROW_PANEL ? "narrow" : ""}" role="toolbar" aria-label="Sandbox actions">
        ${panelBarButton(this.width, { icon: "diff", label: "Diff", title: "Show the diff of this sandbox's work", run: () => this.openChanges(null), off: !this.can("changes") })}
        ${panelBarButton(this.width, { icon: "lock", label: "Env", title: `Environment variables of ${box.name}`, run: () => (this.env = true) })}
      </div>
      ${this.renderEnv(row)}
      <nsb-place-pr-dialog .row=${row} .repository=${this.pr ?? ""} .open=${this.pr !== null} @nsb-pr-closed=${() => (this.pr = null)} @nsb-pr-created=${() => void this.read("changes")}></nsb-place-pr-dialog>
      ${renderConfirmDialog(this, this.confirm, (ok) => {
        const c = this.confirm;
        this.confirm = null;
        if (ok && c) void c.run();
      })}`;
  }
}

customElements.define("nsb-place-panel", NsbPlacePanel);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-place-panel": NsbPlacePanel;
  }
}
