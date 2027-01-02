import { LitElement, css, html } from "lit";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { ARTIFACTS_SOURCE, effectiveArtifacts, noArtifacts, startsWith, tickArtifact, withFiles } from "../artifacts";
import { ARTIFACTS_CHANGED_EVENT } from "../artifacts-sync";
import { listNames } from "../bulk";
import { fileSize } from "../drawer";
import { NO_PICKS, effectiveIds, pickRow, rowsFromStores, tick } from "../entry-picks";
import { errorText, notifyError } from "../errors";
import { type GetsEntry, type GetsEvent, type GetsGroup, usePicks } from "../gets";
import { artifactsCheck, artifactsList } from "../ipc/artifacts";
import type { ArtifactEntry } from "../ipc/bindings/ArtifactEntry";
import type { ArtifactPicks } from "../ipc/bindings/ArtifactPicks";
import type { ChosenFile } from "../ipc/bindings/ChosenFile";
import type { EntryPicks } from "../ipc/bindings/EntryPicks";
import type { McpEntry } from "../ipc/bindings/McpEntry";
import type { PickRow } from "../ipc/bindings/PickRow";
import type { SkillEntry } from "../ipc/bindings/SkillEntry";
import { storeImportApply, storeImportPreview, storeList } from "../ipc/env";
import { mcpList } from "../ipc/mcp";
import { skillsList } from "../ipc/skills";
import { GIVEN_ALL, GIVEN_PROJECT, nearestFirst, newInLibrary, onlyPicked, onlyPickedFiles, unseen, unticked, untickedFiles } from "../launch-picks";
import { NO_MCP_TEXT, agentHasMcp } from "../mcp";
import { authStatus, cancelSignIn, followMcpAuth, onAuthChanged, proxyIsDown, retryAuth, signIn, signInOrigin } from "../mcp-auth";
import { type RowAction, checkFailure, ensureChecked, isChecking, onCheckChanged, rowAction } from "../mcp-check";
import { effectiveMcpIds, tickMcp } from "../mcp-picks";
import { UNSUPPORTED_AGENT, effectiveSkillIds, skillsSupported, tickSkill } from "../skill-picks";
import "./nsb-artifact-dialog";
import type { NsbArtifactDialog } from "./nsb-artifact-dialog";
import "./nsb-env-editor";
import { type EnvImportDetail, type NsbEnvEditor, pickEnvFile } from "./nsb-env-editor";
import "./nsb-gets";
import "./nsb-mcp-add-sheet";
import type { McpAddedDetail, NsbMcpAddSheet } from "./nsb-mcp-add-sheet";
import "./nsb-mcp-dialog";
import type { McpSavedDetail, NsbMcpDialog } from "./nsb-mcp-dialog";
import "./nsb-skill-add-sheet";
import type { NsbSkillAddSheet, SkillsAddedDetail } from "./nsb-skill-add-sheet";
import "./nsb-skill-dialog";
import type { NsbSkillDialog, SkillSavedDetail } from "./nsb-skill-dialog";
import "./nsb-store-dialog";
import type { NsbStoreDialog, StoreSavedDetail } from "./nsb-store-dialog";

/** What the launch form sends of the library. */
export interface LibraryPicks {
  skills: EntryPicks;
  mcp: EntryPicks;
  picks: EntryPicks;
  artifacts: ArtifactPicks;
}

/** Detail of `nsb-library-stale`: the store to read again. */
export type LibraryStore = "skills" | "mcp" | "variables";

/** Who started a sign-in from here (`mcp-auth.ts` `signInOrigin`). */
const ORIGIN = "launch";

/** What a server still needs, as an action of its entry. */
function needsOf(action: RowAction): GetsEntry["needs"] {
  switch (action.kind) {
    case "connect":
    case "reconnect":
      return { label: action.kind === "connect" ? "Connect" : "Reconnect", ...(action.disabled ? { off: action.reason } : {}) };
    case "connecting":
      return { label: "Connecting", busy: true };
    case "add-token":
      return { label: "Add token" };
    case "retry":
      return { label: "Try again" };
    default:
      return undefined;
  }
}

/**
 * "What it gets" of a sandbox on this computer: `nsb-gets` over the Skills, MCP servers, Secrets,
 * Environment and Artifacts stores, and the dialogs that add to them or change an entry. What is
 * made from here is chosen at once. The form has the stores' entries; the artifacts are read here.
 *
 * Fires `nsb-library-pick` (detail: the part of {@link LibraryPicks} that changed),
 * `nsb-library-stale` (detail: a {@link LibraryStore}) and `problem` (detail: what keeps Launch
 * off, "" when nothing does).
 */
export class NsbLaunchLibrary extends LitElement {
  static properties = {
    agent: {},
    project: { attribute: false },
    alone: { type: Boolean },
    skills: { attribute: false },
    servers: { attribute: false },
    rows: { attribute: false },
    picked: { attribute: false },
    store: {},
    disabled: { type: Boolean },
    artifacts: { state: true },
    own: { state: true }
  };

  agent = "";
  /** The project's id, for the files that are given to it. */
  project: string | null = null;
  /** The agent works without anyone, so it starts at once. */
  alone = false;
  skills: readonly SkillEntry[] = [];
  servers: readonly McpEntry[] = [];
  rows: readonly PickRow[] = [];
  picked: LibraryPicks = { skills: NO_PICKS, mcp: NO_PICKS, picks: NO_PICKS, artifacts: noArtifacts() };
  /** What the secret store is called. */
  store = "encrypted secret store";
  disabled = false;
  artifacts: ArtifactEntry[] = [];
  /** What `picked.artifacts.files` are, by path. */
  own: ReadonlyMap<string, ChosenFile> = new Map();
  /** The problem last sent. */
  private told = "";
  private stops: (() => void)[] = [];

  static styles = css`
    :host {
      display: block;
      min-width: 0;
    }
  `;

  connectedCallback(): void {
    super.connectedCallback();
    window.addEventListener(ARTIFACTS_CHANGED_EVENT, this.onArtifactsChanged);
    const redraw = () => this.requestUpdate();
    this.stops = [onAuthChanged(redraw), onCheckChanged(redraw)];
    void followMcpAuth();
    void this.loadArtifacts();
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    window.removeEventListener(ARTIFACTS_CHANGED_EVENT, this.onArtifactsChanged);
    this.stops.forEach((stop) => stop());
    this.stops = [];
  }

  protected willUpdate(changed: Map<PropertyKey, unknown>): void {
    if (changed.has("picked") && this.picked.artifacts.files.some((f) => !this.own.has(f))) void this.look(this.picked.artifacts.files);
  }

  protected updated(changed: Map<PropertyKey, unknown>): void {
    // The servers it gets are checked when they are first seen here; nothing waits for that.
    if (agentHasMcp(this.agent) && (changed.has("servers") || changed.has("picked") || changed.has("agent"))) {
      const used = effectiveMcpIds(unticked(this.servers), this.picked.mcp);
      const chosen = this.servers.filter((s) => used.has(s.id));
      queueMicrotask(() => ensureChecked(chosen));
    }
    if (this.problem === this.told) return;
    this.told = this.problem;
    this.dispatchEvent(new CustomEvent<string>("problem", { detail: this.told }));
  }

  private readonly onArtifactsChanged = (): void => void this.loadArtifacts();

  private async loadArtifacts(): Promise<void> {
    try {
      this.artifacts = (await artifactsList()).map((r) => r.entry);
    } catch (err) {
      // Nothing is listed then; creation still gives the files in Rust.
      console.warn(`nanosb: could not list the artifacts: ${errorText(err)}`);
    }
  }

  /** Read size and problems of files of this computer. */
  private async look(paths: readonly string[]): Promise<void> {
    try {
      const own = new Map(this.own);
      for (const f of await artifactsCheck([...paths])) own.set(f.path, f);
      this.own = own;
    } catch (err) {
      console.warn(`nanosb: could not read the chosen files: ${errorText(err)}`);
    }
  }

  /** Files that can't be used: Launch waits until they are left out. */
  get problem(): string {
    const bad = this.picked.artifacts.files.flatMap((f) => (this.own.get(f)?.problem ? [this.own.get(f)!.name] : []));
    return bad.length === 0 ? "" : `Leave out ${listNames(bad)} under Artifacts: ${bad.length === 1 ? "it" : "they"} can't be put into a sandbox.`;
  }

  /**
   * What the launch sends: what is ticked, and every other default left out. It reads the stores
   * once more, and fails when something would go along that the form did not show.
   */
  async settled(): Promise<LibraryPicks> {
    const [skills, servers, secrets, env, files] = await Promise.all([skillsList(), mcpList(), storeList("secret"), storeList("env"), artifactsList()]);
    const rows = rowsFromStores(secrets.entries, env.entries, NO_PICKS);
    const artifacts = files.map((r) => r.entry);
    const { picked } = this;
    const byDefault = (e: { default: boolean }) => e.default;
    const more = [
      ...(skillsSupported(this.agent) ? unseen(this.skills, skills, byDefault) : []),
      ...(agentHasMcp(this.agent) ? unseen(this.servers, servers, byDefault) : []),
      ...unseen(this.rows, rows, byDefault),
      ...unseen(this.artifacts, artifacts, (a) => startsWith(a.given, this.project))
    ];
    if (more.length > 0) {
      (["skills", "mcp", "variables"] as const).forEach((store) => this.stale(store));
      this.artifacts = artifacts;
      throw new Error(newInLibrary(more.map((e) => e.name)));
    }
    return {
      skills: onlyPicked(skills, picked.skills),
      mcp: onlyPicked(servers, picked.mcp),
      picks: onlyPicked(rows, picked.picks),
      artifacts: onlyPickedFiles(artifacts, picked.artifacts, this.project)
    };
  }

  private pick(part: Partial<LibraryPicks>): void {
    this.picked = { ...this.picked, ...part };
    this.dispatchEvent(new CustomEvent<Partial<LibraryPicks>>("nsb-library-pick", { detail: part }));
  }

  private stale(store: LibraryStore): void {
    this.dispatchEvent(new CustomEvent<LibraryStore>("nsb-library-stale", { detail: store }));
  }

  private find<T extends HTMLElement>(tag: string): T {
    return this.renderRoot.querySelector<T>(tag)!;
  }

  // ── The groups ──

  private groups(): GetsGroup[] {
    const { picked } = this;
    const all = { choose: true, new: true, import: true, edit: true };
    const mine = (projects: readonly string[] | undefined) => this.project !== null && (projects ?? []).includes(this.project);
    const given = (e: { default: boolean; projects?: readonly string[] | null }) => (e.default ? { given: GIVEN_ALL } : mine(e.projects ?? []) ? { given: GIVEN_PROJECT } : {});
    const skills = effectiveSkillIds(unticked(this.skills), picked.skills);
    const servers = effectiveMcpIds(unticked(this.servers), picked.mcp);
    const rows = effectiveIds(unticked(this.rows), picked.picks);
    const files = effectiveArtifacts(untickedFiles(this.artifacts), picked.artifacts, this.project);
    return [
      {
        kind: "skills",
        can: all,
        ...(skillsSupported(this.agent) ? {} : { off: UNSUPPORTED_AGENT }),
        entries: nearestFirst(this.skills.map((s) => ({ id: s.id, name: s.name, about: s.description, on: skills.has(s.id), ...given(s) })))
      },
      {
        kind: "mcp",
        can: all,
        ...(agentHasMcp(this.agent) ? {} : { off: NO_MCP_TEXT }),
        entries: nearestFirst(this.servers.map((s) => ({ id: s.id, name: s.name, about: s.description, on: servers.has(s.id), ...given(s), ...(servers.has(s.id) ? { needs: needsOf(this.actionOf(s)) } : {}) })))
      },
      {
        kind: "variables",
        can: all,
        entries: nearestFirst(this.rows.map((r) => ({
          id: r.id,
          name: r.name,
          about: r.variable,
          secret: r.kind === "secret",
          slot: r.variable,
          on: rows.has(r.id),
          ...given(r),
          ...(r.missing ? { problem: "It has no value any more. Edit it to set one." } : {})
        })))
      },
      {
        kind: "artifacts",
        can: { choose: true, upload: true, edit: true },
        note: this.alone ? "They are put into ~/.uploads. The agent starts at once, so it may begin before they are there." : "They are in ~/.uploads before the agent starts.",
        entries: [
          ...nearestFirst(this.artifacts.map((a) => ({
            id: a.id,
            name: a.name,
            about: fileSize(a.size),
            on: files.has(a.id),
            ...(startsWith(a.given, this.project) ? { given: a.given.to === "all" ? GIVEN_ALL : GIVEN_PROJECT } : {})
          }))),
          ...picked.artifacts.files.flatMap((path) => {
            const f = this.own.get(path);
            return f ? [{ id: path, name: f.name, about: path, on: true, own: true, ...(f.problem === null ? {} : { problem: f.problem }) }] : [];
          })
        ]
      }
    ];
  }

  private actionOf(s: McpEntry): RowAction {
    return rowAction(s, authStatus(s.id), { place: "panel", checking: isChecking(s.id), proxyDown: proxyIsDown(s), failure: checkFailure(s) });
  }

  // ── What the user does ──

  private readonly onGets = (e: CustomEvent<GetsEvent>): void => {
    const d = e.detail;
    switch (d.do) {
      case "use":
        return this.use(d.kind, d.ids);
      case "leave":
        return this.leave(d.kind, d.id);
      case "edit":
        return this.edit(d.kind, d.id);
      case "act":
        return this.act(d.id);
      case "new":
        if (d.kind === "skills") return this.find<NsbSkillDialog>("nsb-skill-dialog").openNew();
        if (d.kind === "mcp") return this.find<NsbMcpDialog>("nsb-mcp-dialog").openNew();
        return this.find<NsbStoreDialog>("nsb-store-dialog").openAdd();
      case "import":
        if (d.kind === "skills") return void this.find<NsbSkillAddSheet>("nsb-skill-add-sheet").show("catalog");
        if (d.kind === "mcp") return void this.find<NsbMcpAddSheet>("nsb-mcp-add-sheet").show("catalog");
        return void this.importEnv();
      case "upload":
        if (d.library) return void this.find<NsbArtifactDialog>("nsb-artifact-dialog").openUpload();
        return void this.upload();
    }
  };

  private use(kind: GetsGroup["kind"], ids: readonly string[]): void {
    const { picked } = this;
    const before = new Set(
      this.groups()
        .find((g) => g.kind === kind)!
        .entries.filter((e) => e.on && !e.own)
        .map((e) => e.id)
    );
    switch (kind) {
      case "skills":
        return this.pick({ skills: usePicks(before, ids, picked.skills, (p, id, on) => tickSkill(unticked(this.skills), p, id, on)) });
      case "mcp":
        for (const id of before) if (!ids.includes(id)) this.stopSignIn(id);
        return this.pick({ mcp: usePicks(before, ids, picked.mcp, (p, id, on) => tickMcp(unticked(this.servers), p, id, on)) });
      case "variables":
        return this.pick({ picks: usePicks(before, ids, picked.picks, (p, id, on) => tick(unticked(this.rows), p, id, on)) });
      case "artifacts":
        return this.pick({
          artifacts: usePicks(before, ids, picked.artifacts, (p, id, on) => {
            const entry = untickedFiles(this.artifacts).find((a) => a.id === id);
            return entry ? tickArtifact(p, entry, this.project, on) : p;
          })
        });
    }
  }

  private leave(kind: GetsGroup["kind"], id: string): void {
    const { artifacts } = this.picked;
    if (kind === "artifacts" && artifacts.files.includes(id)) return this.pick({ artifacts: { ...artifacts, files: artifacts.files.filter((f) => f !== id) } });
    const group = this.groups().find((g) => g.kind === kind)!;
    this.use(kind, group.entries.filter((e) => e.on && !e.own && e.id !== id).map((e) => e.id));
  }

  /** A sign-in that was started here for a server that it doesn't get after all. */
  private stopSignIn(id: string): void {
    if (authStatus(id)?.state === "signing_in" && signInOrigin(id) === ORIGIN) void cancelSignIn(id, this.servers.find((s) => s.id === id)?.name ?? id);
  }

  private edit(kind: GetsGroup["kind"], id: string): void {
    if (kind === "skills") return void this.find<NsbSkillDialog>("nsb-skill-dialog").openEdit(id);
    if (kind === "mcp") {
      const server = this.servers.find((s) => s.id === id);
      return void (server && this.find<NsbMcpDialog>("nsb-mcp-dialog").openEdit(server));
    }
    if (kind === "artifacts") {
      const file = this.artifacts.find((a) => a.id === id);
      return void (file && this.find<NsbArtifactDialog>("nsb-artifact-dialog").openEdit(file));
    }
    const row = this.rows.find((r) => r.id === id);
    if (row) this.find<NsbStoreDialog>("nsb-store-dialog").openEditOf(row.kind, row);
  }

  /** Connect a server, or give it its token. */
  private act(id: string): void {
    const server = this.servers.find((s) => s.id === id);
    if (!server) return;
    const action = this.actionOf(server);
    if (action.kind === "retry") void retryAuth(id, server.name);
    else if (action.kind === "add-token") void this.find<NsbMcpDialog>("nsb-mcp-dialog").openEdit(server, { focus: "headers", key: action.key });
    else if (action.kind === "connect" || action.kind === "reconnect") void signIn(id, server.name, ORIGIN);
  }

  private async upload(): Promise<void> {
    try {
      const chosen = await openDialog({ multiple: true, directory: false, title: "Files only for this sandbox" });
      if (chosen === null) return;
      const paths = Array.isArray(chosen) ? chosen : [chosen];
      await this.look(paths);
      const { artifacts } = this.picked;
      this.pick({ artifacts: { ...artifacts, files: withFiles(artifacts.files, paths) } });
    } catch (err) {
      notifyError("Could not choose files", err, { source: ARTIFACTS_SOURCE });
    }
  }

  // ── What was made from here is chosen ──

  private gotSkills(entries: readonly SkillEntry[]): void {
    const fresh = entries.filter((e) => !this.skills.some((s) => s.id === e.id));
    const all = [...this.skills, ...fresh];
    this.skills = all;
    this.pick({ skills: entries.reduce((p, e) => tickSkill(unticked(all), p, e.id, true), this.picked.skills) });
    this.stale("skills");
  }

  private gotServers(entries: readonly McpEntry[]): void {
    const all = [...this.servers.map((s) => entries.find((e) => e.id === s.id) ?? s), ...entries.filter((e) => !this.servers.some((s) => s.id === e.id))];
    this.servers = all;
    this.pick({ mcp: entries.reduce((p, e) => tickMcp(unticked(all), p, e.id, true), this.picked.mcp) });
    this.stale("mcp");
  }

  private gotVariables(rows: readonly PickRow[]): void {
    const all = [...this.rows, ...rows];
    this.rows = all;
    this.pick({ picks: rows.reduce((p, r) => tick(unticked(all), p, r.id, true), this.picked.picks) });
    this.stale("variables");
  }

  private onSkillSaved(e: CustomEvent<SkillSavedDetail>): void {
    e.stopPropagation();
    if (this.skills.some((s) => s.id === e.detail.entry.id)) this.stale("skills");
    else this.gotSkills([e.detail.entry]);
  }

  private onServerSaved(e: CustomEvent<McpSavedDetail>): void {
    e.stopPropagation();
    if (this.servers.some((s) => s.id === e.detail.entry.id)) this.stale("mcp");
    else this.gotServers([e.detail.entry]);
  }

  private onVariableSaved(e: CustomEvent<StoreSavedDetail>): void {
    e.stopPropagation();
    const { entry } = e.detail;
    if (this.rows.some((r) => r.id === entry.id)) this.stale("variables");
    else this.gotVariables([pickRow((e.currentTarget as NsbStoreDialog).kind, entry)]);
  }

  private async onArtifactsSaved(): Promise<void> {
    const before = new Set(this.artifacts.map((a) => a.id));
    await this.loadArtifacts();
    const fresh = this.artifacts.filter((a) => !before.has(a.id));
    if (fresh.length > 0) this.pick({ artifacts: untickedFiles(fresh).reduce((p, a) => tickArtifact(p, a, this.project, true), this.picked.artifacts) });
  }

  private async importEnv(): Promise<void> {
    try {
      const path = await pickEnvFile("Import .env file");
      if (path) this.find<NsbEnvEditor>("nsb-env-editor").showImport(await storeImportPreview(path));
    } catch (err) {
      notifyError("Could not read the .env file", err, { source: "environment" });
    }
  }

  private onImported(e: CustomEvent<EnvImportDetail>): void {
    e.stopPropagation();
    const { path, picks } = e.detail;
    e.detail.respondWith(
      storeImportApply(path, picks).then(
        (r) => {
          const rows = [...r.secrets.entries.map((x) => pickRow("secret", x)), ...r.env.entries.map((x) => pickRow("env", x))];
          this.gotVariables(rows.filter((x) => !this.rows.some((had) => had.id === x.id)));
        },
        (err: unknown) => {
          // A half-done import shows after a reload.
          this.stale("variables");
          throw err;
        }
      )
    );
  }

  render() {
    const stop = (e: Event) => e.stopPropagation();
    // The dialogs' controls fire composed changes of their own: none of them leaves.
    return html`<div @change=${stop} @input=${stop}>
      <nsb-gets .groups=${this.groups()} ?disabled=${this.disabled} @nsb-gets=${this.onGets}></nsb-gets>
      <nsb-skill-dialog @nsb-skill-saved=${this.onSkillSaved}></nsb-skill-dialog>
      <nsb-skill-add-sheet
        mode="sandbox"
        .inSandbox=${[...effectiveSkillIds(unticked(this.skills), this.picked.skills)]}
        @nsb-skills-added=${(e: CustomEvent<SkillsAddedDetail>) => {
          stop(e);
          this.gotSkills(e.detail.entries);
        }}
      ></nsb-skill-add-sheet>
      <nsb-mcp-dialog @nsb-mcp-saved=${this.onServerSaved}></nsb-mcp-dialog>
      <nsb-mcp-add-sheet
        mode="sandbox"
        .inSandbox=${[...effectiveMcpIds(unticked(this.servers), this.picked.mcp)]}
        @nsb-mcp-added=${(e: CustomEvent<McpAddedDetail>) => {
          stop(e);
          this.gotServers(e.detail.entries);
        }}
      ></nsb-mcp-add-sheet>
      <nsb-store-dialog both .store=${this.store} @nsb-store-saved=${this.onVariableSaved}></nsb-store-dialog>
      <nsb-env-editor @nsb-env-import=${this.onImported}></nsb-env-editor>
      <nsb-artifact-dialog @nsb-artifacts-saved=${() => void this.onArtifactsSaved()}></nsb-artifact-dialog>
    </div>`;
  }
}

customElements.define("nsb-launch-library", NsbLaunchLibrary);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-launch-library": NsbLaunchLibrary;
  }
}
