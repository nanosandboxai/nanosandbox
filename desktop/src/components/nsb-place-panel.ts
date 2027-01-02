import { LitElement, css, html, nothing } from "lit";
import { repeat } from "lit/directives/repeat.js";
import type { MenuEntry } from "@nanosandbox/ui/menu";
import type { AddOnAct } from "../ipc/bindings/AddOnAct";
import type { AddOnGivenFile } from "../ipc/bindings/AddOnGivenFile";
import type { AddOnHasEntry } from "../ipc/bindings/AddOnHasEntry";
import type { AddOnLook } from "../ipc/bindings/AddOnLook";
import type { AddOnRepository } from "../ipc/bindings/AddOnRepository";
import type { AddOnSeen } from "../ipc/bindings/AddOnSeen";
import type { AgentSession } from "../ipc/bindings/AgentSession";
import { addonForget, addonLook } from "../ipc/client";
import { agentName } from "../mcp";
import { OUTPUTS_SHOWN, outputName, type OutputFile } from "../changed-files";
import { CANT_OPEN, DELETE_TITLE, PANEL_SESSIONS, deleteBody, shownSessions } from "../conversations";
import { fileSize } from "../drawer";
import { errorText, notifyError } from "../errors";
import { PANEL_SECTIONS, inOrder } from "../panel-sections";
import { bytes, duration } from "../format";
import { notify } from "../notices";
import { whenText } from "../sandbox-drawer";
import { placeState, type PlaceActDetail, type PlaceChange, type PlaceConversationDetail, type PlaceDiffDetail, type PlaceOpenDetail, type PlaceRow } from "../places";
import { renderConfirmDialog, type Confirm } from "./confirm-dialog";
import { barIcon, kitIcon, whereIconStyles, whereMark, type BarIconName } from "./icons";
import { filesCount, prButtons, repositoryTotals } from "./nsb-place-changes";
import { NARROW_PANEL, chooseButton, entryRow, factLine, factStyles, failedNote, idLine, outputRow, panelHead, panelMeters, panelSection, repositoryRow, reviewButton, rowStyles, sessionRow, type PanelAction } from "./panel-parts";
import { wsDrawerStyles } from "./ws-drawer.styles";
import "./nsb-place-changes";
import "./nsb-place-pr-dialog";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/chip";
import "@nanosandbox/ui/icon-button";
import "@nanosandbox/ui/skeleton";

/** How often the times are counted again. */
const TICK_MS = 15_000;
/** How often a section is read again. Each read runs a program in the sandbox. */
const READ_MS = 60_000;
/** The same for what the agent changes as it works. */
const LIVE_MS = 30_000;
const SOURCE = "workspace-drawer";
const WHILE_IT_RUNS = "Shown while the sandbox runs.";

/** What the panel reads. */
const LIVE: readonly string[] = ["sessions", "outputs", "changes", "usage"];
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
const FACTS = ["Runs in", "Project", "Repositories", "Agent", "Size", "Rate", "Started", "Ends", "Volumes", "Image"];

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
      .share {
        flex: none;
        display: inline-flex;
        gap: 6px;
        margin-left: 8px;
      }
      .top,
      .problem {
        padding: 0 14px;
      }
      .problem {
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
      this.allSessions = this.allOutputs = false;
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
      if (this.can(part) && (!last || Date.now() - last.at >= (LIVE.includes(part) ? LIVE_MS : READ_MS))) void this.read(part);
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
          notify({ tone: "success", title: "Session deleted", detail: s.title, source: SOURCE });
        } catch (err) {
          notifyError("Could not delete the session", err, { source: SOURCE });
        }
        void this.read("sessions");
      }
    };
  }

  // ── render ──────────────────────────────────────────────────────────────

  private renderHead(row: PlaceRow) {
    const { box } = row;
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
      where: html`${box.project ? html`<span class="proj">${box.project}</span>` : nothing}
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
    if (read?.error) return this.failed(part, read.error);
    if (read?.seen) return null;
    if (!this.can(part)) return html`<p class="note">${WHILE_IT_RUNS}</p>`;
    return html`<div aria-busy="true" aria-label="Reading"><nsb-skeleton style="width:60%"></nsb-skeleton></div>`;
  }

  private failed(part: Part, error: string) {
    return failedNote(error, () => void this.read(part));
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
      if (list.length === 0) return html`${missing}<p class="note">${PANEL_SECTIONS.sessions.empty}</p>`;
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
    return panelSection("sessions", {
      count: seen?.supported ? list.length : "",
      actions: seen?.supported && live ? html`<nsb-icon-button class="new" slot="actions" label="New session" tip="New" @click=${() => this.converse(null)}>${barIcon("plus")}</nsb-icon-button>` : nothing,
      rows: body()
    });
  }

  /** What it has of one kind, by name. It is chosen on its page. */
  private renderGets(key: "skills" | "mcp" | "secrets" | "variables", mine: (e: AddOnHasEntry) => boolean) {
    const entries = this.seen("gets")?.entries.filter(mine) ?? [];
    return panelSection(key, { count: entries.length, actions: this.renderChoose(key), note: this.missing("gets"), rows: entries.length > 0 ? html`<div class="rows">${entries.map(entryRow)}</div>` : null });
  }

  private renderChoose(key: "skills" | "mcp" | "secrets" | "variables" | "artifacts") {
    const { name } = PANEL_SECTIONS[key];
    return this.can("page") ? chooseButton(key === "mcp" ? "servers" : key, `${name} of this sandbox are chosen on its page`, () => this.act("page")) : nothing;
  }

  private renderArtifacts() {
    const files = this.seen("artifacts")?.files ?? [];
    const row = (f: AddOnGivenFile) => {
      const name = f.path.slice(f.path.lastIndexOf("/") + 1);
      const about = [f.size === null ? "" : fileSize(f.size), f.updated_ms === null ? "" : whenText(f.updated_ms, this.now)].filter(Boolean).join(", ");
      return html`<div class="it" data-name=${name}><span class="lab"><button class="nm" title=${f.path} ?disabled=${!this.can("files")} @click=${() => this.openFile(f.path)}>${name}</button><span class="m">${about}</span></span></div>`;
    };
    return panelSection("artifacts", { count: files.length, actions: this.renderChoose("artifacts"), note: this.missing("artifacts"), rows: files.length > 0 ? html`<div class="rows">${files.map(row)}</div>` : null });
  }

  private renderOutputs() {
    const files = this.seen("outputs")?.files ?? [];
    const all: OutputFile[] = files.map((f) => ({ repo: "", path: f.path, status: "A", changed_ms: f.updated_ms }));
    const shown = this.allOutputs ? all : all.slice(0, OUTPUTS_SHOWN);
    const more = all.length - shown.length;
    return panelSection("outputs", {
      count: all.length,
      note: this.missing("outputs"),
      rows:
        all.length === 0
          ? null
          : html`<div class="list">${shown.map((o) => outputRow({ ...o, ...outputName(o.path, all), on: false, open: () => this.can("files") && this.openFile(o.path) }, nothing))}</div>
              ${more > 0 ? html`<button class="more" @click=${() => (this.allOutputs = true)}>Show more (${more})</button>` : nothing}`
    });
  }

  private renderRepository(r: AddOnRepository) {
    const name = r.path.slice(r.path.lastIndexOf("/") + 1) || r.path;
    return html`<div class="group">${repositoryRow({ width: this.width, name, title: [r.branch, `${filesCount(r)} changed`].filter(Boolean).join(" · "), on: null, ...repositoryTotals(r), open: () => this.openChanges(r.path) }, prButtons(r, this.can("pull_request") && !r.pull_request ? () => (this.pr = r.path) : null))}</div>`;
  }

  /** Changes are for a sandbox with a Git repository: as it was read, else as it was started, and why it can't be read. */
  private hasGit({ box }: PlaceRow): boolean {
    const seen = this.seen("changes");
    if (seen) return seen.repositories.length > 0;
    return box.branch !== null || box.facts.some((f) => f.label === "Repositories") || Boolean(this.reads.changes?.error);
  }

  private renderChanges(row: PlaceRow) {
    if (!this.hasGit(row)) return nothing;
    const changed = this.seen("changes")?.repositories.filter((r) => r.files.length > 0) ?? [];
    const files = changed.reduce((n, r) => n + r.files.length, 0);
    return panelSection("changes", {
      count: changed.some((r) => r.more) ? `${files}+` : files,
      actions: changed.length > 0 && this.can("changes") ? reviewButton(() => this.openChanges(null)) : nothing,
      note: this.missing("changes"),
      rows: changed.length > 0 ? changed.map((r) => this.renderRepository(r)) : null
    });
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
      .active=${this.active && this.confirm === null && this.pr === null}
      @nsb-back=${() => (this.screen = null)}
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
    return panelSection("details", { rows: html`<dl aria-label="Details">${facts.map((f) => factLine(f.label, f.value))} ${idLine(box.id, () => void this.copy(box.id))}</dl>` });
  }

  render() {
    const row = this.row;
    if (!row) return nothing;
    const { box } = row;
    // What it costs stays in sight here; the list of sandboxes does not say it.
    const top = [box.facts.find((f) => f.label === "Rate")?.value, box.note].filter(Boolean).join(" · ");
    return html`${this.renderHead(row)} ${box.problem ? html`<p class="note problem" role="alert">${box.problem}</p>` : top ? html`<p class="note top">${top}</p>` : nothing}
      ${this.renderScreen()}
      <div class="body" ?hidden=${this.screen !== null}>
        ${inOrder({
          details: () => this.renderDetails(row),
          sessions: () => this.renderSessions(row),
          skills: () => this.renderGets("skills", (e) => e.kind === "skill"),
          mcp: () => this.renderGets("mcp", (e) => e.kind === "mcp"),
          secrets: () => this.renderGets("secrets", (e) => e.kind === "variable" && e.secret),
          variables: () => this.renderGets("variables", (e) => e.kind === "variable" && !e.secret),
          artifacts: () => this.renderArtifacts(),
          outputs: () => this.renderOutputs(),
          changes: () => this.renderChanges(row)
        })}
      </div>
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
