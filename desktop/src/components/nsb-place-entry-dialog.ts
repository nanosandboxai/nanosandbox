import { LitElement, css, html, nothing } from "lit";
import { live } from "lit/directives/live.js";
import { count } from "../bulk";
import { errorText } from "../errors";
import { placeLibraryAgain, placeLibraryAsked, placeLibraryCancel, placeLibraryEntry, placeLibrarySave } from "../ipc/place-library";
import type { AddOnPlace } from "../ipc/bindings/AddOnPlace";
import type { ChosenFile } from "../ipc/bindings/ChosenFile";
import type { PlaceChange } from "../ipc/bindings/PlaceChange";
import type { PlaceEntry } from "../ipc/bindings/PlaceEntry";
import type { PlaceEntryForm } from "../ipc/bindings/PlaceEntryForm";
import type { PlaceKind } from "../ipc/bindings/PlaceKind";
import type { PlaceResult } from "../ipc/bindings/PlaceResult";
import type { PlaceValue } from "../ipc/bindings/PlaceValue";
import { notify } from "../notices";
import { EMPTY_ENTRY, entryReady, localEntries, MAX_COPIES, nameRules, newEntry, PLACE_KINDS, sentEntry, type LocalEntry } from "../place-library";
import { thisComputer } from "../projects";
import { boxSizing } from "../styles/shared";
import { RULES, fieldRules, type FieldRules } from "../validation";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/checkbox";
import type { NsbCheckbox } from "@nanosandbox/ui/checkbox";
import "@nanosandbox/ui/dialog";
import "@nanosandbox/ui/icon-button";
import "@nanosandbox/ui/row";
import "@nanosandbox/ui/segmented";
import "@nanosandbox/ui/select";
import "@nanosandbox/ui/text-field";
import type { ValueDetail } from "@nanosandbox/ui/text-field";
import { barIcon, barIconStyles } from "./icons";
import "./nsb-file-picker";
import type { FilesDetail } from "./nsb-file-picker";
import { settingsStyles } from "./settings.styles";

/** Detail of `nsb-place-saved`: the entries that are saved now, where that is certain. */
export type PlaceSavedDetail = { ids: string[] };

/** How often the page is asked for its answer. */
const POLL = 2000;

const TRANSPORTS = [
  { value: "stdio", label: "Command" },
  { value: "http", label: "HTTP" },
  { value: "sse", label: "SSE" }
];

type Step = "closed" | "reading" | "form" | "copy" | "waiting" | "answered";
type TextField = "name" | "description" | "instructions" | "command" | "url" | "variable" | "username" | "value";

interface FieldOptions {
  label: string;
  help: string;
  placeholder?: string;
  rules?: FieldRules;
  mono?: boolean;
  multiline?: boolean;
  type?: "text" | "password";
}

/**
 * Add or edit an entry of a place, or copy entries of this computer there. The
 * place saves nothing before the person says yes on its own page in the
 * browser: the dialog waits for that, and says what became of each entry.
 *
 * Fires `nsb-place-saved` (detail: {@link PlaceSavedDetail}) when the place's entries may have changed.
 */
export class NsbPlaceEntryDialog extends LitElement {
  static properties = {
    kind: {},
    place: { attribute: false },
    entries: { attribute: false },
    step: { state: true },
    form: { state: true },
    files: { state: true },
    project: { state: true },
    launch: { state: true },
    locals: { state: true },
    ticked: { state: true },
    busy: { state: true },
    error: { state: true },
    notes: { state: true },
    saving: { state: true },
    results: { state: true }
  };

  kind: PlaceKind = "skills";
  place!: AddOnPlace;
  /** What the place has already. */
  entries: PlaceEntry[] = [];
  step: Step = "closed";
  form: PlaceEntryForm = EMPTY_ENTRY;
  files: ChosenFile[] = [];
  /** The project that gets a new entry; `""`: none yet. */
  project = "";
  /** The entry is made for a sandbox that is about to start: in this project, `""` in none. */
  launch: string | null = null;
  /** What this computer has; `null`: not read yet. */
  locals: LocalEntry[] | null = null;
  ticked: string[] = [];
  busy = false;
  error = "";
  notes: string[] = [];
  /** The person said yes, and the place is saving it. */
  saving = false;
  results: PlaceResult[] = [];

  /** The entry that is edited, as it was read; `null`: a new one. */
  private was: { id: string; revision: string; name: string } | null = null;
  /** The changes that wait, and the names of their entries. */
  private asked: { id: string; place: string; kind: PlaceKind; names: Map<string, string>; from: "form" | "copy" } | null = null;
  private timer: ReturnType<typeof setTimeout> | null = null;
  /** Goes up with each opening: an answer for an earlier one is dropped. */
  private turn = 0;

  static styles = [
    boxSizing,
    settingsStyles,
    barIconStyles,
    css`
      nsb-dialog {
        --dialog-width: 600px;
      }
      .notice,
      .note {
        margin: 8px 0 0;
      }
      .kv {
        display: grid;
        grid-template-columns: minmax(0, 2fr) minmax(0, 3fr) auto;
        gap: 8px;
        margin-bottom: 8px;
      }
      .kv nsb-text-field {
        width: 100%;
        --nsb-control-width: 100%;
      }
      .list {
        list-style: none;
        margin: 0;
        padding: 0;
        max-height: 46vh;
        overflow-y: auto;
        scrollbar-width: thin;
      }
      .list li {
        padding: 8px 2px;
        border-bottom: 1px solid var(--border-subtle);
        font-size: var(--fs-sm);
      }
      .list li:last-child {
        border-bottom: 0;
      }
      .list small {
        display: block;
        color: var(--text-muted);
        font-size: var(--fs-xs);
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
      }
      .list nsb-checkbox + small {
        margin-left: 30px;
      }
      .list .name {
        font: 500 var(--fs-sm) var(--mono);
        overflow-wrap: anywhere;
      }
      .list .bad {
        color: var(--err);
        white-space: normal;
      }
    `
  ];

  disconnectedCallback(): void {
    super.disconnectedCallback();
    this.close();
  }

  /** Open on a new entry for a sandbox that is about to start in `project` of `place`. */
  openFor(place: AddOnPlace, kind: PlaceKind, project: string): void {
    this.place = place;
    this.kind = kind;
    void this.openEntry(null);
    this.launch = project;
  }

  /** A sandbox that is started here gets a secret only through its project, so it is given to that. */
  private toSecret(secret: boolean): void {
    const kind = secret ? "secrets" : "variables";
    if (kind === this.kind) return;
    const { name, variable } = this.form;
    this.kind = kind;
    this.form = { ...newEntry(kind), name, variable };
    this.project = secret ? (this.launch ?? "") : "";
  }

  /** Open on `entry` as the place has it now, or on a new one. */
  async openEntry(entry: PlaceEntry | null): Promise<void> {
    const turn = this.begin();
    if (entry === null) {
      this.form = newEntry(this.kind);
      this.step = "form";
      return;
    }
    this.was = { id: entry.id, revision: entry.revision, name: entry.name };
    this.step = "reading";
    try {
      const sheet = await placeLibraryEntry(this.of(), entry.id);
      if (turn !== this.turn) return;
      this.was = { id: entry.id, revision: sheet.revision, name: sheet.entry.name ?? entry.name };
      this.form = this.kind === "secrets" || this.kind === "registries" ? { ...sheet.entry, value: "" } : sheet.entry;
      this.step = "form";
    } catch (err) {
      if (turn === this.turn) this.error = errorText(err);
    }
  }

  /** Choose entries of this computer to copy. */
  async openCopy(): Promise<void> {
    const turn = this.begin();
    this.step = "copy";
    try {
      const locals = await localEntries(this.kind);
      if (turn === this.turn) this.locals = locals;
    } catch (err) {
      if (turn === this.turn) this.error = errorText(err);
    }
  }

  private begin(): number {
    this.close();
    this.was = null;
    this.project = "";
    this.launch = null;
    this.files = [];
    this.locals = null;
    this.ticked = [];
    return this.turn;
  }

  /** Close, and take back what still waits for an answer. */
  private close(): void {
    this.turn += 1;
    if (this.timer !== null) clearTimeout(this.timer);
    this.timer = null;
    const asked = this.asked;
    this.asked = null;
    if (asked && this.step === "waiting") {
      // (It ends by itself when this doesn't get through. It may have been answered just now.)
      void placeLibraryCancel({ place: asked.place, kind: asked.kind }, asked.id).then(
        () => this.saved(),
        () => this.saved()
      );
    }
    this.step = "closed";
    this.busy = false;
    this.error = "";
    this.notes = [];
    this.saving = false;
    this.results = [];
    // No typed value stays behind.
    this.form = EMPTY_ENTRY;
  }

  private of() {
    return { place: this.place.id, kind: this.kind };
  }

  private saved(ids: string[] = []): void {
    this.dispatchEvent(new CustomEvent<PlaceSavedDetail>("nsb-place-saved", { detail: { ids } }));
  }

  private patch(p: Partial<PlaceEntryForm>): void {
    this.form = { ...this.form, ...p };
    this.error = "";
  }

  private canSend(): boolean {
    if (this.busy) return false;
    if (this.step === "copy") return this.ticked.length > 0 && this.ticked.length <= MAX_COPIES;
    return this.step === "form" && entryReady(this.kind, this.form, this.was === null);
  }

  private changes(): { changes: PlaceChange[]; names: Map<string, string> } {
    const names = new Map<string, string>();
    const project = this.project || null;
    if (this.step === "form") {
      const id = this.was?.id ?? crypto.randomUUID();
      names.set(id, this.form.name ?? "");
      return { changes: [{ id, revision: this.was?.revision ?? null, entry: sentEntry(this.kind, this.form), from: null, project: this.was ? null : project }], names };
    }
    const changes = (this.locals ?? [])
      .filter((l) => this.ticked.includes(l.id))
      .map((l): PlaceChange => {
        const there = this.there(l);
        const id = there?.id ?? crypto.randomUUID();
        names.set(id, l.name);
        return { id, revision: there?.revision ?? null, entry: EMPTY_ENTRY, from: l.id, project: there ? null : project };
      });
    return { changes, names };
  }

  /** The entry of the place that a copy of `l` takes the place of. */
  private there(l: LocalEntry): PlaceEntry | undefined {
    return this.entries.find((e) => e.name === l.name);
  }

  private async send(): Promise<void> {
    if (!this.canSend()) return;
    const from = this.step === "copy" ? "copy" : "form";
    const { changes, names } = this.changes();
    const [turn, of] = [this.turn, this.of()];
    this.busy = true;
    this.error = "";
    try {
      const asked = await placeLibrarySave(of, changes);
      if (turn !== this.turn) {
        // Closed meanwhile.
        await placeLibraryCancel(of, asked.id).catch(() => undefined);
        return;
      }
      this.asked = { id: asked.id, ...of, names, from };
      this.notes = asked.notes;
      this.step = "waiting";
      this.wait();
    } catch (err) {
      if (turn === this.turn) this.error = errorText(err);
    } finally {
      if (turn === this.turn) this.busy = false;
    }
  }

  private wait(): void {
    this.timer = setTimeout(() => void this.poll(), POLL);
  }

  private async poll(): Promise<void> {
    const [turn, asked] = [this.turn, this.asked];
    if (!asked) return;
    try {
      const answer = await placeLibraryAsked({ place: asked.place, kind: asked.kind }, asked.id);
      if (turn !== this.turn) return;
      this.error = "";
      this.saving = answer.state === "saving";
      if (answer.state === "answered") return this.answered(answer.results, asked.names);
      if (answer.state === "unknown") {
        this.saved();
        this.back(`It isn't certain whether this was saved. Close this and look at the list of ${this.place.name} before you try again.`);
        return;
      }
      if (answer.state === "expired") {
        this.back("The page was open for too long, so nothing was saved. Try again.");
        return;
      }
    } catch (err) {
      if (turn !== this.turn) return;
      // It can still be answered: asked again.
      this.error = errorText(err);
    }
    this.wait();
  }

  private answered(results: PlaceResult[], names: Map<string, string>): void {
    this.saved(results.filter((r) => r.state === "done").map((r) => r.id));
    if (results.length > 0 && results.every((r) => r.state === "done")) {
      const { noun } = PLACE_KINDS[this.kind];
      const what = results.length === 1 ? (names.get(results[0].id) ?? "") : count(results.length, noun);
      notify({ tone: "success", title: `${what} saved in ${this.place.name}`, detail: this.notes.join(" ") || undefined, source: "addon" });
      this.close();
      return;
    }
    if (results.length <= 1) {
      const [r] = results;
      this.back(r?.state === "failed" ? (r.why ?? "It could not be saved.") : "You said no on the page, so nothing was saved.");
      return;
    }
    this.results = results;
    this.step = "answered";
  }

  /** Back to what was filled in, with the reason. A secret's value stays until the dialog closes. */
  private back(why: string): void {
    this.step = this.asked?.from ?? "form";
    this.asked = null;
    this.notes = [];
    this.saving = false;
    this.error = why;
  }

  private async again(): Promise<void> {
    if (!this.asked) return;
    try {
      await placeLibraryAgain(this.of(), this.asked.id);
    } catch (err) {
      this.error = errorText(err);
    }
  }

  private enter(e: KeyboardEvent): void {
    if (e.key !== "Enter" || e.isComposing || e.keyCode === 229) return;
    e.preventDefault();
    void this.send();
  }

  private field(key: TextField, o: FieldOptions) {
    return html`<nsb-row label=${o.label} help=${o.help}>
      <nsb-text-field
        class=${key}
        ?mono=${o.mono ?? false}
        ?multiline=${o.multiline ?? false}
        ?autofocus=${key === "name"}
        type=${o.type ?? "text"}
        placeholder=${o.placeholder ?? ""}
        ${fieldRules(o.rules ?? {})}
        .value=${live(this.form[key] ?? "")}
        @input=${(e: CustomEvent<ValueDetail>) => this.patch({ [key]: e.detail.value })}
        @keydown=${(e: KeyboardEvent) => (o.multiline ? undefined : this.enter(e))}
      ></nsb-text-field>
    </nsb-row>`;
  }

  private renderValues(key: "env" | "headers") {
    const rows = this.form[key] ?? [];
    const what = key === "env" ? "variable" : "header";
    const set = (i: number, p: Partial<PlaceValue>) => this.patch({ [key]: rows.map((r, n) => (n === i ? { ...r, ...p } : r)) });
    return html`<nsb-row label=${key === "env" ? "Variables" : "Headers"} help=${"Write no key here: a value like ${API_KEY} comes from the secrets and variables of the sandbox"}>
        <nsb-button size="sm" @click=${() => this.patch({ [key]: [...rows, { name: "", value: "" }] })}>Add ${what}</nsb-button>
      </nsb-row>
      ${rows.map(
        (r, i) => html`<div class="kv">
          <nsb-text-field mono label="Name of ${what} ${i + 1}" placeholder=${key === "env" ? "API_KEY" : "Authorization"} ${fieldRules(key === "env" ? RULES.useEnv : RULES.mcpHeader)} .value=${live(r.name)} @input=${(e: CustomEvent<ValueDetail>) => set(i, { name: e.detail.value })}></nsb-text-field>
          <nsb-text-field mono label="Value of ${r.name || `${what} ${i + 1}`}" placeholder=${"${API_KEY}"} ${fieldRules(RULES.envValue)} .value=${live(r.value)} @input=${(e: CustomEvent<ValueDetail>) => set(i, { value: e.detail.value })}></nsb-text-field>
          <nsb-icon-button label="Remove ${r.name || `${what} ${i + 1}`}" @click=${() => this.patch({ [key]: rows.filter((_, n) => n !== i) })}>${barIcon("x")}</nsb-icon-button>
        </div>`
      )}`;
  }

  private renderServer() {
    const f = this.form;
    return html`<nsb-row label="Connects by" help="A command runs inside the sandbox">
        <nsb-segmented label="Connects by" .options=${TRANSPORTS} .value=${f.transport ?? "stdio"} @change=${(e: CustomEvent<ValueDetail>) => this.patch({ transport: e.detail.value })}></nsb-segmented>
      </nsb-row>
      ${f.transport === "stdio"
        ? html`${this.field("command", { label: "Command", help: "What starts the server", placeholder: "npx", mono: true })}
            <nsb-row label="Arguments" help="One on each line">
              <!-- free text: the arguments of a command -->
              <nsb-text-field class="args" mono multiline .value=${live((f.args ?? []).join("\n"))} @input=${(e: CustomEvent<ValueDetail>) => this.patch({ args: e.detail.value.split("\n") })}></nsb-text-field>
            </nsb-row>
            ${this.renderValues("env")}`
        : html`${this.field("url", { label: "Address", help: "Where the server is", placeholder: "https://mcp.example.com", rules: RULES.mcpUrl, mono: true })} ${this.renderValues("headers")}`}`;
  }

  private renderProject() {
    const projects = this.place.projects ?? [];
    if (projects.length === 0 || this.kind === "registries") return nothing;
    if (this.launch !== null && this.kind === "secrets") {
      return html`<p class="note">It is given to the project ${projects.find((p) => p.id === this.project)?.name ?? ""}: a sandbox that starts from this computer gets a secret only through its project.</p>`;
    }
    return html`<nsb-row label="Give to project" help="You can change this in the project later">
      <nsb-select
        label="Give to project"
        .options=${[{ value: "", label: "None yet" }, ...projects.map((p) => ({ value: p.id, label: p.name }))]}
        .value=${this.project}
        @change=${(e: CustomEvent<ValueDetail>) => (this.project = e.detail.value)}
      ></nsb-select>
    </nsb-row>`;
  }

  /** A variable or a secret, for a sandbox that is about to start. */
  private renderSecrecy() {
    if (this.launch === null || !this.place.library?.includes("secrets")) return nothing;
    const options = [
      { value: "variables", label: "Variable" },
      { value: "secrets", label: "Secret", disabled: this.launch === "" }
    ];
    return html`<nsb-row label="Kind" help=${this.launch === "" ? "A secret needs a project: choose one for the sandbox first" : "A secret's value is never shown again"}>
      <nsb-segmented label="Kind" .options=${options} .value=${this.kind} @change=${(e: CustomEvent<ValueDetail>) => this.toSecret(e.detail.value === "secrets")}></nsb-segmented>
    </nsb-row>`;
  }

  private renderForm() {
    const isNew = this.was === null;
    const { noun } = PLACE_KINDS[this.kind];
    const name = this.field("name", { label: "Name", help: this.kind === "artifacts" ? "Its file name in the sandbox" : `What this ${noun[0]} is called`, rules: nameRules(this.kind), mono: true });
    const project = isNew ? this.renderProject() : nothing;
    const variable = () => this.field("variable", { label: "Variable", help: "The environment variable it sets", placeholder: "MY_VARIABLE", rules: RULES.entryVariable, mono: true });
    switch (this.kind) {
      case "skills":
        return html`${name} ${this.field("description", { label: "Description", help: "What the agent reads to decide to use it", placeholder: "Review a diff for bugs" })}
        ${this.field("instructions", { label: "Instructions", help: "What the agent does then (Markdown)", mono: true, multiline: true })} ${project}`;
      case "mcp":
        return html`${name} ${this.field("description", { label: "Description", help: "Optional" })} ${this.renderServer()} ${project}`;
      case "variables":
        return html`${this.renderSecrecy()} ${name} ${variable()} ${this.field("value", { label: "Value", help: "Plain text, shown in the list", rules: RULES.envValue, mono: true })} ${project}`;
      case "secrets":
        return html`${this.renderSecrecy()} ${name} ${variable()}
        ${this.field("value", { label: "Value", help: isNew ? "Never shown again" : "Never shown; leave blank to keep it", placeholder: isNew ? "Value" : "Unchanged", rules: RULES.secretValue, mono: true, type: "password" })} ${project}`;
      case "registries":
        return html`${isNew ? this.field("name", { label: "Registry", help: "The first part of an image's name", placeholder: "ghcr.io", rules: RULES.registry, mono: true }) : nothing}
        ${this.field("username", { label: "User name", help: "The registry's own; for ghcr.io your GitHub name", rules: RULES.registryUser })}
        ${this.field("value", { label: "Password", help: isNew ? "Or an access token; never shown again" : "Never shown; leave blank to keep it", placeholder: isNew ? "Password or token" : "Unchanged", rules: RULES.secretValue, mono: true, type: "password" })}`;
      case "artifacts":
        return html`<nsb-file-picker .files=${this.files} ?busy=${this.busy} hint=${isNew ? "" : "Leave this empty to keep the file and change only its name."} @change=${(e: CustomEvent<FilesDetail>) => this.chose(e.detail)}></nsb-file-picker>
          ${name} ${project}`;
    }
  }

  private chose(files: ChosenFile[]): void {
    this.files = files;
    const file = files.find((f) => f.problem === null);
    this.patch({ file: file?.path ?? null, name: this.form.name || (file?.name ?? "") });
  }

  private renderCopy() {
    const { noun } = PLACE_KINDS[this.kind];
    if (this.locals === null) return this.error ? nothing : html`<p class="note" role="status">Reading the ${noun[1]} of this computer…</p>`;
    if (this.locals.length === 0) return html`<p class="note">There are no ${noun[1]} on this computer.</p>`;
    const anyNew = this.locals.some((l) => this.ticked.includes(l.id) && !this.there(l));
    return html`<ul class="list">
        ${this.locals.map((l) => {
          const on = this.ticked.includes(l.id);
          const line = l.off ?? (this.there(l) ? `Replaces the one in ${this.place.name}` : l.about);
          return html`<li>
            <nsb-checkbox
              label=${l.name}
              .checked=${live(on)}
              ?disabled=${l.off !== null || (!on && this.ticked.length >= MAX_COPIES)}
              @change=${(e: Event) => (this.ticked = (e.currentTarget as NsbCheckbox).checked ? [...this.ticked, l.id] : this.ticked.filter((id) => id !== l.id))}
              ><span class="name">${l.name}</span></nsb-checkbox
            >
            <small title=${line}>${line}</small>
          </li>`;
        })}
      </ul>
      ${this.ticked.length >= MAX_COPIES ? html`<p class="note">At most ${MAX_COPIES} at once.</p>` : nothing} ${anyNew ? this.renderProject() : nothing}`;
  }

  private renderAnswered() {
    const text = (r: PlaceResult) => (r.state === "done" ? "Saved" : r.state === "refused" ? "You said no" : (r.why ?? "It could not be saved"));
    return html`<ul class="list" aria-label="What was saved">
      ${this.results.map((r) => html`<li><span class="name">${this.asked?.names.get(r.id) ?? ""}</span><small class=${r.state === "failed" ? "bad" : ""}>${text(r)}</small></li>`)}
    </ul>`;
  }

  private heading(): string {
    const { noun } = PLACE_KINDS[this.kind];
    if (this.step === "waiting") return this.saving ? "Saving…" : "Confirm in your browser";
    if (this.step === "answered") return "Not everything was saved";
    if (this.step === "copy") return `Copy ${noun[1]} to ${this.place.name}`;
    return this.was ? `Edit ${this.was.name}` : `Add ${noun[0]} to ${this.place.name}`;
  }

  /** Whom an entry reaches that is made while a sandbox is set up: more than only that one. */
  private reach(): string {
    if (this.launch === null) return "";
    if (this.kind === "artifacts") return " The file stays in the library there, also for later sandboxes. This sandbox gets it too.";
    return this.kind === "secrets" ? " All sandboxes of the project can get this secret." : "";
  }

  private about(): string {
    switch (this.step) {
      case "waiting":
        return `${this.place.name} opened a page in your browser that shows what will be saved. Nothing is saved before you say yes there.`;
      case "copy":
        return `They stay on ${thisComputer().replace("This", "this")} too. Later changes here don't reach the copies.`;
      case "answered":
        return "";
      default:
        return `Saved in ${this.place.name} once you confirm it in your browser.${this.reach()}`;
    }
  }

  private renderActions() {
    if (this.step === "answered") return html`<nsb-button slot="actions" variant="filled" data-close="cancel">Close</nsb-button>`;
    if (this.step === "waiting") {
      return html`<nsb-button slot="actions" ?disabled=${this.saving} @click=${() => this.close()}>Cancel</nsb-button>
        <nsb-button slot="actions" variant="filled" ?disabled=${this.saving} @click=${() => void this.again()}>Open again</nsb-button>`;
    }
    const label = this.step === "copy" ? (this.ticked.length > 0 ? `Copy ${this.ticked.length}` : "Copy") : "Continue";
    return html`<nsb-button slot="actions" data-close="cancel">Cancel</nsb-button>
      <nsb-button slot="actions" class="send" variant="filled" ?loading=${this.busy} ?disabled=${!this.canSend()} @click=${() => void this.send()}>${label}</nsb-button>`;
  }

  render() {
    if (!this.place) return nothing;
    const body =
      this.step === "form"
        ? this.renderForm()
        : this.step === "copy"
          ? this.renderCopy()
          : this.step === "answered"
            ? this.renderAnswered()
            : this.step === "reading" && !this.error
              ? html`<p class="note" role="status">Reading it from ${this.place.name}…</p>`
              : nothing;
    return html`<nsb-dialog heading=${this.heading()} .open=${this.step !== "closed"} ?persistent=${this.step === "waiting" || this.busy} @close=${() => this.step !== "closed" && this.close()}>
      ${this.about()}
      <div slot="body">
        ${body} ${this.notes.map((n) => html`<p class="note">${n}</p>`)} ${this.error ? html`<div class="notice" role="alert">${this.error}</div>` : nothing}
      </div>
      ${this.renderActions()}
    </nsb-dialog>`;
  }
}

customElements.define("nsb-place-entry-dialog", NsbPlaceEntryDialog);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-place-entry-dialog": NsbPlaceEntryDialog;
  }
}
