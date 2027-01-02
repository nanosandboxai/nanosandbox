import { LitElement, css, html, nothing } from "lit";
import { live } from "lit/directives/live.js";
import type { AddOnGets } from "../ipc/bindings/AddOnGets";
import type { PlaceKind } from "../ipc/bindings/PlaceKind";
import type { AddOnField } from "../ipc/bindings/AddOnField";
import type { AddOnOption } from "../ipc/bindings/AddOnOption";
import type { AddOnValue } from "../ipc/bindings/AddOnValue";
import type { SavedProject } from "../ipc/bindings/SavedProject";
import type { AddOnPlace } from "../ipc/bindings/AddOnPlace";
import type { PlaceProjectForm } from "../ipc/bindings/PlaceProjectForm";
import type { PlaceProjectSheet } from "../ipc/bindings/PlaceProjectSheet";
import { placeProjectChange, placeProjectForm, placeProjectNew, projectGets, projectGive, projectSave, projectsList, toApiError } from "../ipc/client";
import { errorText } from "../errors";
import { folderSource, repositorySource, type Source, type SourceKind } from "../launch-sources";
import { HERE, newRequest, runsOnOptions } from "../place-form";
import { changedBy, groupsOf, type GetsEvent } from "../gets";
import { agentName } from "../mcp";
import { CUSTOM, IMAGE_PLACEHOLDER } from "../new-agent";
import { knownProjects, thisComputer, type Project } from "../projects";
import { RULES, fieldRules, problem } from "../validation";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/dialog";
import "@nanosandbox/ui/segmented";
import "@nanosandbox/ui/select";
import "@nanosandbox/ui/text-field";
import "./nsb-artifact-dialog";
import type { NsbArtifactDialog } from "./nsb-artifact-dialog";
import "./nsb-gets";
import "./nsb-mcp-dialog";
import type { NsbMcpDialog } from "./nsb-mcp-dialog";
import "./nsb-place-entry-dialog";
import type { NsbPlaceEntryDialog } from "./nsb-place-entry-dialog";
import "./nsb-skill-dialog";
import type { NsbSkillDialog } from "./nsb-skill-dialog";
import "./nsb-store-dialog";
import type { NsbStoreDialog } from "./nsb-store-dialog";
import "./nsb-give-access";
import "./nsb-image-check";
import "./nsb-source-list";

const SECTIONS: readonly { kind: SourceKind; title: string }[] = [
  { kind: "folders", title: "Folders (optional)" },
  { kind: "repositories", title: "Git repositories (optional)" }
];

/** What the web app says for a choice that a project leaves open. */
const ANY = "Chosen at each launch";

/** Why a project in `place` ({@link HERE}: on this computer) can't have this name, or "". A name is there once in each. */
export function nameTaken(name: string, place: string, id: string | null): string {
  const wanted = name.trim().toLowerCase();
  const taken = knownProjects().some((p) => p.id !== id && (p.away?.place ?? HERE) === place && p.name.toLowerCase() === wanted);
  return taken ? "Another project already has this name." : "";
}

/**
 * New project, or Edit project for `project`: its name, and the folders and Git repositories
 * its sandboxes can start with. Only the name is needed. Nothing is copied or changed: the
 * lists are what a launch offers. It can be in one of `places` instead, which takes repositories
 * only, and says which agent and which of its own fields can be chosen. Why the core refuses it stays in the dialog. Fires
 * `nsb-close`, and `nsb-project-saved` (detail: a `SavedProject`).
 */
export class NsbProjectDialog extends LitElement {
  static properties = {
    open: { type: Boolean },
    project: { attribute: false },
    places: { attribute: false },
    place: {},
    at: { state: true },
    name: { state: true },
    folders: { state: true },
    repositories: { state: true },
    sheet: { state: true },
    agent: { state: true },
    image: { state: true },
    values: { state: true },
    gets: { state: true },
    picks: { state: true },
    busy: { state: true },
    error: { state: true }
  };

  open = false;
  /** The project to change; null makes one. */
  project: Project | null = null;
  places: readonly AddOnPlace[] = [];
  /** Where a new one is at first: a place's id, or {@link HERE}. */
  place: string = HERE;
  /** Where the new one will be. */
  at: string = HERE;
  /** The id of a new one in a place, the same at each try. */
  private request = "";
  /** The new one that was saved here, when the rest of it failed. */
  private made: string | null = null;
  name = "";
  folders: Source[] = [];
  repositories: Source[] = [];
  /** The project as its place has it now, and what can be chosen; null: on this computer, or not read yet. */
  sheet: PlaceProjectSheet | null = null;
  agent = "";
  /** The image of the person's own: beside the agents in a place, alone on this computer. */
  image = "";
  values: Record<string, AddOnValue> = {};
  /** What its new sandboxes get now; null: not read yet. */
  gets: AddOnGets[] | null = null;
  /** What was ticked or unticked of it. */
  picks: Record<string, boolean> = {};
  busy = false;
  error = "";
  private asked = 0;

  static styles = css`
    nsb-dialog {
      --dialog-width: 560px;
    }
    .form {
      display: grid;
      grid-template-columns: minmax(0, 1fr);
      gap: 8px;
      font-size: var(--fs-sm);
    }
    h5 {
      margin: 12px 0 0;
      font-size: var(--fs-sm);
      font-weight: 600;
      color: var(--text);
    }
    h5:first-child {
      margin-top: 0;
    }
    nsb-text-field {
      width: 100%;
    }
    .help {
      margin: 8px 0 0;
      color: var(--text-muted);
      font-size: var(--fs-xs);
    }
    ul {
      margin: 0;
      padding-left: 18px;
      color: var(--text-muted);
    }
    .help.on {
      margin: 0;
    }
    .notice {
      margin: 8px 0 0;
      padding: 6px 10px;
      border-radius: var(--radius-sm);
      background: rgba(var(--err-rgb), 0.08);
      color: var(--err);
      font-size: var(--fs-sm);
      line-height: 1.45;
      overflow-wrap: anywhere;
    }
  `;

  protected willUpdate(changed: Map<string, unknown>): void {
    if (!this.open || !changed.has("open")) return;
    const p = this.project;
    this.name = p?.name ?? "";
    this.folders = (p?.folders ?? []).map((f) => folderSource(f, false));
    this.repositories = (p?.repositories ?? []).map((r) => repositorySource(r, false));
    this.error = "";
    this.agent = "";
    this.image = p?.image ?? "";
    this.at = p ? (p.away?.place ?? HERE) : this.takers().some((t) => t.id === this.place) ? this.place : HERE;
    this.request = newRequest();
    this.made = null;
    void this.read();
  }

  /** Ask the place for the project as it is now, or for what a new one can have. */
  private async read(): Promise<void> {
    const turn = ++this.asked;
    this.sheet = null;
    this.gets = null;
    this.picks = {};
    try {
      if (this.at === HERE) {
        const gets = await projectGets(this.project?.id ?? null);
        if (turn === this.asked) this.gets = gets;
        return;
      }
      const sheet = await placeProjectForm(this.at, this.project?.away?.project ?? null);
      if (turn !== this.asked) return;
      this.sheet = sheet;
      this.gets = sheet.gets;
      this.agent = sheet.agent ?? "";
      if (this.project !== null) this.image = sheet.image ?? "";
      this.values = Object.fromEntries(sheet.fields.flatMap((f) => (f.value === null ? [] : [[f.id, f.value]])));
      if (this.project === null) return;
      this.name = sheet.name;
      this.repositories = sheet.repositories.map((r) => repositorySource({ address: r.address, copy: null }, false));
    } catch (err) {
      if (turn === this.asked) this.error = errorText(err);
    }
  }

  /** The places that can have projects. */
  private takers(): AddOnPlace[] {
    return this.places.filter((p) => p.projects !== undefined || p.off !== null);
  }

  private fire<T>(name: string, detail: T): void {
    this.dispatchEvent(new CustomEvent<T>(name, { detail, bubbles: true, composed: true }));
  }

  /** Why it can't have this name. */
  private nameError(): string {
    return nameTaken(this.name, this.at, this.project?.id ?? null);
  }

  /** It has an image of the person's own instead of an agent. */
  private get custom(): boolean {
    return this.at === HERE ? this.image.trim() !== "" : this.agent === CUSTOM;
  }

  private imageError(): string {
    return this.custom ? problem(this.image, RULES.imageRef) : "";
  }

  /** Whether an image goes to the place's page, where the person confirms it. */
  private get confirms(): boolean {
    return this.at !== HERE && this.custom && this.image.trim() !== (this.sheet?.image ?? "");
  }

  private async submit(): Promise<void> {
    if (this.busy || this.nameError() !== "" || problem(this.name, RULES.projectName) !== "" || this.imageError() !== "") return;
    this.busy = true;
    this.error = "";
    try {
      this.fire<SavedProject>("nsb-project-saved", this.at === HERE ? await this.saveHere() : await this.saveAway());
    } catch (err) {
      const changed = toApiError(err).code === "Changed";
      if (changed) await this.read();
      this.error = changed && this.sheet ? `${errorText(err)} This is how it is now. Make your change again.` : errorText(err);
    } finally {
      this.busy = false;
    }
  }

  private async saveHere(): Promise<SavedProject> {
    const values = (list: readonly Source[]) => list.map((s) => s.value);
    const saved = await projectSave({ id: this.project?.id ?? this.made, name: this.name.trim(), folders: values(this.folders), repositories: values(this.repositories), image: this.image.trim() || null });
    if (Object.keys(this.picks).length === 0) return saved;
    try {
      await projectGive(saved.id, this.picks);
    } catch (err) {
      // A new one is there now: the next try changes it.
      this.made = saved.id;
      throw toApiError({ ...toApiError(err), message: `The project is saved, but not what it gets. ${errorText(err)}` });
    }
    return saved;
  }

  private async saveAway(): Promise<SavedProject> {
    const { project, sheet } = this;
    // The branch that work is based on stays with its repository.
    const branch = (address: string) => sheet?.repositories.find((r) => r.address === address)?.branch ?? null;
    const repositories = this.repositories.map((r) => ({ address: r.value, branch: branch(r.value) }));
    const form = { place: this.at, id: project?.away?.project ?? this.request, name: this.name.trim(), repositories, agent: this.agent, image: this.confirms ? this.image.trim() : null, values: this.values, picks: this.picks, from: null, home_volume: null };
    if (project === null) return placeProjectNew(form);
    try {
      await placeProjectChange(form, sheet?.revision ?? "");
    } catch (err) {
      if (form.image !== null) await this.follow(form);
      throw err;
    }
    return { id: project.id, projects: await projectsList() };
  }

  /** The rest of `form` may be saved without its image: the next try then changes that state. */
  private async follow(form: PlaceProjectForm): Promise<void> {
    const now = await placeProjectForm(form.place, form.id).catch(() => null);
    const same = now?.name === form.name && now.repositories.map((r) => r.address).join(" ") === form.repositories.map((r) => r.address).join(" ");
    // (Another state is somebody else's: the next try says so.)
    if (now && same && this.sheet) this.sheet = { ...this.sheet, revision: now.revision, image: now.image };
  }

  private renderImage(label: string, help: string) {
    return html`<h5>${label}</h5>
      <nsb-text-field
        id="image"
        mono
        label="Image"
        placeholder=${IMAGE_PLACEHOLDER}
        ${fieldRules(this.at === HERE && this.image === "" ? {} : RULES.imageRef)}
        help=${help}
        ?disabled=${this.busy}
        .value=${live(this.image)}
        @input=${(e: CustomEvent<{ value: string }>) => {
          this.image = e.detail.value;
          this.error = "";
        }}
      ></nsb-text-field>
      <nsb-image-check .place=${this.places.find((p) => p.id === this.at) ?? null} .image=${this.image}></nsb-image-check>`;
  }

  private renderSelect(id: string, label: string, options: AddOnOption[], value: string, set: (value: string) => void, help = "") {
    return html`<h5>${label}</h5>
      <nsb-select id=${id} label=${label} .options=${options} .value=${live(value)} help=${help} ?disabled=${this.busy} @change=${(e: CustomEvent<{ value: string }>) => set(e.detail.value)}></nsb-select>`;
  }

  /** What a launch in this project of a place starts with. */
  private renderSheet() {
    if (this.at === HERE) return this.renderImage("Custom image (optional)", "Launches in this project start from it instead of an agent. You can change it each time.");
    const sheet = this.sheet;
    if (!sheet) return this.error === "" ? html`<p class="help on" role="status">Checking…</p>` : nothing;
    const place = this.places.find((p) => p.id === this.at);
    const name = place?.name ?? "";
    // (A place that takes no images here may still have one that was set elsewhere.)
    const own = place?.images ? CUSTOM : sheet.image !== null ? sheet.agent : null;
    const ownLabel = place?.images ? "Custom image" : (sheet.image ?? "");
    const help = !own || this.agent !== own ? "A launch in this project starts with these choices. You can change them each time." : place?.images ? "" : `Another image is set in ${name}'s web app.`;
    const agents = [{ value: "", label: ANY }, ...sheet.agents.map((a) => ({ value: a, label: agentName(a) })), ...(own ? [{ value: own, label: ownLabel }] : [])];
    const choice = (f: AddOnField) => {
      const value = this.values[f.id];
      return this.renderSelect(`field-${f.id}`, f.label, f.choices, typeof value === "string" ? value : "", (v) => (this.values = { ...this.values, [f.id]: v }), f.help ?? "");
    };
    return html`${this.renderSelect("agent", "Agent", agents, this.agent, (v) => (this.agent = v), help)}
      ${place?.images && this.custom ? this.renderImage("Image", `You get a terminal in it. ${name} asks you to confirm it in your browser.`) : nothing}
      ${sheet.fields.filter((f) => f.kind === "choice").map(choice)}`;
  }

  /** What its new sandboxes get, with what was changed here. */
  private get getsNow(): AddOnGets[] {
    return (this.gets ?? []).map((g) => ({ ...g, entries: g.entries.map((e) => ({ ...e, on: this.picks[e.id] ?? e.on })) }));
  }

  private pick(done: GetsEvent): void {
    const picks = { ...this.picks, ...changedBy(this.getsNow, done) };
    const was = new Map((this.gets ?? []).flatMap((g) => g.entries.map((e) => [e.id, e.on])));
    this.picks = Object.fromEntries(Object.entries(picks).filter(([id, on]) => was.get(id) !== on));
  }

  /** The kinds that a new entry can be made of here. */
  private get makes(): readonly PlaceKind[] {
    return this.at === HERE ? ["skills", "mcp", "variables", "artifacts"] : (this.places.find((p) => p.id === this.at)?.library ?? []);
  }

  private onGets(done: GetsEvent): void {
    if (done.do !== "new" && done.do !== "upload") return this.pick(done);
    const find = <T extends HTMLElement>(tag: string) => this.renderRoot.querySelector<T>(tag)!;
    const place = this.places.find((p) => p.id === this.at);
    if (place) return find<NsbPlaceEntryDialog>("nsb-place-entry-dialog").openFor(place, done.kind, this.project?.away?.project ?? "");
    if (done.kind === "skills") return find<NsbSkillDialog>("nsb-skill-dialog").openNew();
    if (done.kind === "mcp") return find<NsbMcpDialog>("nsb-mcp-dialog").openNew();
    if (done.kind === "variables") return find<NsbStoreDialog>("nsb-store-dialog").openAdd();
    find<NsbArtifactDialog>("nsb-artifact-dialog").openUpload();
  }

  /** Something was made from here: it is in the list, and chosen where the project can have it. */
  private async remade(): Promise<void> {
    const had = new Set((this.gets ?? []).flatMap((g) => g.entries.map((e) => e.id)));
    const turn = this.asked;
    try {
      const gets = this.at === HERE ? await projectGets(this.project?.id ?? null) : (await placeProjectForm(this.at, this.project?.away?.project ?? null)).gets;
      if (turn !== this.asked) return;
      this.gets = gets;
      const fresh = gets.flatMap((g) => g.entries).filter((e) => !had.has(e.id) && !e.on && e.held === null);
      this.picks = { ...this.picks, ...Object.fromEntries(fresh.map((e) => [e.id, true])) };
    } catch (err) {
      if (turn === this.asked) this.error = errorText(err);
    }
  }

  /** The dialogs for a new entry. Their own changes don't leave them. */
  private renderMakers() {
    const stop = (e: Event) => e.stopPropagation();
    const made = (e: Event) => {
      stop(e);
      void this.remade();
    };
    return html`<div @change=${stop} @input=${stop} @close=${stop}>
      ${this.at !== HERE
        ? html`<nsb-place-entry-dialog @nsb-place-saved=${made}></nsb-place-entry-dialog>`
        : html`<nsb-skill-dialog @nsb-skill-saved=${made}></nsb-skill-dialog>
            <nsb-mcp-dialog @nsb-mcp-saved=${made}></nsb-mcp-dialog>
            <nsb-store-dialog both @nsb-store-saved=${made}></nsb-store-dialog>
            <nsb-artifact-dialog @nsb-artifacts-saved=${made}></nsb-artifact-dialog>`}
    </div>`;
  }

  private renderGets() {
    // (An image of the user's own takes nothing of the library.)
    const own = this.at !== HERE && this.custom;
    if (own) return html`<p class="help on">With a custom image its sandboxes get no Git repositories, skills or other entries of ${this.places.find((p) => p.id === this.at)?.name}. What is chosen here stays for when you go back to an agent.</p>`;
    if (this.gets === null || this.gets.length === 0) return nothing;
    return html`<h5>What it gets</h5>
      <p class="help on">A launch in this project offers these first. You choose there what the sandbox gets.</p>
      <nsb-gets whose="this project" .groups=${groupsOf(this.getsNow, this.makes)} ?disabled=${this.busy} @nsb-gets=${(e: CustomEvent<GetsEvent>) => this.onGets(e.detail)} @close=${(e: Event) => e.stopPropagation()}></nsb-gets>
      ${this.renderMakers()}`;
  }

  /** The folders of a project that moved: they stay here. */
  private renderKept() {
    const kept = this.project?.away ? this.folders : [];
    if (kept.length === 0) return nothing;
    return html`<h5>Only on ${thisComputer().replace("This", "this")}, not used in ${this.project?.away?.name}</h5>
      <ul>
        ${kept.map((f) => html`<li>${f.value}</li>`)}
      </ul>`;
  }

  private renderList(kind: SourceKind) {
    return html`<nsb-source-list
      .kind=${kind}
      .items=${this[kind]}
      check
      ?disabled=${this.busy}
      @nsb-source-add=${(e: CustomEvent<Source>) => (this[kind] = [...this[kind], e.detail])}
      @nsb-source-drop=${(e: CustomEvent<string>) => (this[kind] = this[kind].filter((s) => s.value !== e.detail))}
    ></nsb-source-list>`;
  }

  /** Where its sandboxes run; one that is there already says it elsewhere. */
  private renderRunsOn() {
    const places = this.takers();
    if (this.project !== null || places.length === 0) return nothing;
    const at = places.find((p) => p.id === this.at);
    const help = at ? `Sandboxes run in ${at.name}, also while this computer is off. It takes Git repositories, no folders.` : `Sandboxes run on ${thisComputer().replace("This", "this")} and can use its folders.`;
    return html`<h5>Runs on</h5>
      <nsb-segmented
        pills
        label="Runs on"
        .options=${runsOnOptions(places)}
        .value=${this.at}
        ?disabled=${this.busy}
        @change=${(e: CustomEvent<{ value: string }>) => {
          this.at = e.detail.value;
          this.error = "";
          void this.read();
        }}
      ></nsb-segmented>
      <p class="help on">${help}</p>
      ${places.filter((p) => p.off !== null).map((p) => html`<p class="help on">${p.name}: ${p.off}</p>`)}`;
  }

  render() {
    // Until it is read, what is typed would be lost.
    const reading = this.project !== null && this.at !== HERE && this.sheet === null;
    const off = (this.at !== HERE && this.sheet === null) || this.nameError() !== "" || problem(this.name, RULES.projectName) !== "" || this.imageError() !== "";
    return html`<nsb-dialog heading=${this.project ? (this.project.away ? `Edit project in ${this.project.away.name}` : "Edit project") : "New project"} ?persistent=${this.busy} .open=${this.open} @close=${() => this.fire("nsb-close", null)}>
      A project keeps the sandboxes of one piece of work together, with the folders and repositories they can start with.
      <div slot="body">
        ${this.open
          ? html`<div class="form">
              <h5>Name</h5>
              <nsb-text-field
                autofocus
                label="Name"
                placeholder="like Web shop"
                ${fieldRules(RULES.projectName)}
                .error=${this.nameError()}
                ?disabled=${this.busy || reading}
                .value=${live(this.name)}
                @input=${(e: CustomEvent<{ value: string }>) => {
                  this.name = e.detail.value;
                  this.error = "";
                }}
                @keydown=${(e: KeyboardEvent) => {
                  if (e.key !== "Enter") return;
                  e.preventDefault();
                  void this.submit();
                }}
              ></nsb-text-field>
              ${this.renderRunsOn()}
              ${SECTIONS.filter((s) => this.at === HERE || (s.kind === "repositories" && !this.custom)).map(({ kind, title }) => html`<h5>${title}</h5>${this.renderList(kind)}`)}
              ${this.renderKept()} ${this.renderSheet()} ${this.renderGets()}
            </div>
            <p class="help">Only the name is needed.${this.project ? " Changes here apply to new sandboxes only." : ""}</p>`
          : nothing}
        ${this.busy && this.confirms ? html`<p class="help" role="status">Confirm the image in your browser. The rest is saved already.</p>` : nothing}
        ${this.error !== "" ? html`<div class="notice" role="alert">${this.error}</div>` : nothing}
        ${this.error !== "" && this.at !== HERE ? html`<nsb-give-access .place=${this.at} .addresses=${this.repositories.map((r) => r.value)}></nsb-give-access>` : nothing}
      </div>
      <nsb-button slot="actions" ?disabled=${this.busy} @click=${() => this.fire("nsb-close", null)}>Cancel</nsb-button>
      <nsb-button slot="actions" variant="filled" ?loading=${this.busy} ?disabled=${off} @click=${() => void this.submit()}>${this.project ? "Save" : "Create project"}</nsb-button>
    </nsb-dialog>`;
  }
}

customElements.define("nsb-project-dialog", NsbProjectDialog);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-project-dialog": NsbProjectDialog;
  }
}
