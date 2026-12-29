import { LitElement, css, html, nothing } from "lit";
import { live } from "lit/directives/live.js";
import { boxSizing } from "../styles/shared";
import { settingsStyles } from "./settings.styles";
import { RULES, fieldRules, problem } from "../validation";
import { errorText } from "../errors";
import { notify } from "../notices";
import { fileSize } from "../drawer";
import { ARTIFACT, ARTIFACTS_SOURCE, SIZE_HINT, baseName, givenError } from "../artifacts";
import { count } from "../bulk";
import { artifactSave, artifactsAdd, artifactsList, sandboxArtifactKeep } from "../ipc/artifacts";
import type { ArtifactEntry } from "../ipc/bindings/ArtifactEntry";
import type { ChosenFile } from "../ipc/bindings/ChosenFile";
import type { Given } from "../ipc/bindings/Given";
import type { PaneOutput } from "../ipc/bindings/PaneOutput";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/dialog";
import "@nanosandbox/ui/row";
import "@nanosandbox/ui/text-field";
import type { ValueDetail } from "@nanosandbox/ui/text-field";
import "./nsb-file-picker";
import "./nsb-given-field";
import type { NsbFilePicker } from "./nsb-file-picker";

/** What the dialog is open for. */
type Task =
  | { kind: "upload" }
  | { kind: "edit"; entry: ArtifactEntry }
  /** `output`: the agent made the file (where its pane lists it), so it is worth a look first. */
  | { kind: "keep"; sandbox: string; path: string; output: PaneOutput | null };

/** `nsb-artifacts-saved` (not composed): the library changed. */
export const ARTIFACTS_SAVED = "nsb-artifacts-saved";

/**
 * The dialog of the Artifacts library: **Upload** (files, who gets them; a
 * name the library has says "replaces yours" and keeps who gets it), **Edit**
 * (name, another file in its place, who gets it) and **Keep in library** (a
 * file of a sandbox). An error stays in it, with what was saved before it.
 *
 * Methods: {@link NsbArtifactDialog.openUpload}, `openEdit`, `openKeep`.
 */
export class NsbArtifactDialog extends LitElement {
  static properties = {
    open: { type: Boolean, reflect: true },
    task: { state: true },
    name: { state: true },
    files: { state: true },
    given: { state: true },
    have: { state: true },
    busy: { state: true },
    error: { state: true }
  };

  open = false;
  task: Task = { kind: "upload" };
  name = "";
  files: ChosenFile[] = [];
  given: Given = { to: "all" };
  /** The library's names. */
  have: string[] = [];
  busy = false;
  error = "";

  static styles = [
    boxSizing,
    settingsStyles,
    css`
      nsb-dialog {
        --dialog-width: 560px;
      }
      nsb-file-picker {
        margin: 4px 0 8px;
      }
      .lab {
        margin: 8px 0 0;
        font-size: var(--fs-sm);
        color: var(--text-subtle);
      }
      .notice.in-form {
        margin-top: 8px;
      }
      .stays {
        margin: 8px 0 0;
        color: var(--text-muted);
        font-size: var(--fs-sm);
      }
    `
  ];

  private async show(task: Task, name: string, given: Given): Promise<void> {
    this.task = task;
    this.name = name;
    this.given = given;
    this.files = [];
    this.error = "";
    this.open = true;
    try {
      this.have = (await artifactsList()).map((r) => r.entry.name);
    } catch (err) {
      // Saving then says itself that a name is taken.
      console.warn(`nanosb: could not list the artifacts: ${errorText(err)}`);
      this.have = [];
    }
  }

  /** Upload files to the library, starting with these (dropped ones). */
  async openUpload(paths: string[] = []): Promise<void> {
    await this.show({ kind: "upload" }, "", { to: "all" });
    if (paths.length === 0) return;
    await this.updateComplete;
    await this.renderRoot.querySelector<NsbFilePicker>("nsb-file-picker")?.add(paths);
  }

  openEdit(entry: ArtifactEntry): Promise<void> {
    return this.show({ kind: "edit", entry }, entry.name, entry.given);
  }

  /** Keep a file of `sandbox` in the library. */
  openKeep(sandbox: string, path: string, output: PaneOutput | null = null): Promise<void> {
    return this.show({ kind: "keep", sandbox, path, output }, baseName(path), { to: "picked" });
  }

  private nameError(): string {
    const own = this.task.kind === "edit" ? this.task.entry.name : null;
    const name = this.name.trim();
    if (name !== own && this.have.includes(name)) return "Your library has a file with this name";
    return problem(name, RULES.artifactName);
  }

  private get invalid(): boolean {
    if (this.files.some((f) => f.problem !== null)) return true;
    if (this.task.kind === "upload") return this.files.length === 0 || (!this.allReplace && givenError(this.given) !== "");
    return this.nameError() !== "" || givenError(this.given) !== "";
  }

  /** Every chosen file takes the place of one in the library: who gets them stays. */
  private get allReplace(): boolean {
    return this.files.length > 0 && this.files.every((f) => this.have.includes(f.name));
  }

  private async upload(): Promise<string> {
    // With only replacements the choice is not shown and not used; any valid one does.
    const given: Given = this.allReplace ? { to: "picked" } : this.given;
    const out = await artifactsAdd(
      this.files.map((f) => ({ path: f.path, name: f.name, replace: this.have.includes(f.name) })),
      given
    );
    const failed = out.filter((a) => a.error !== null);
    if (failed.length > 0) {
      const names = new Set(failed.map((f) => f.name));
      const saved = this.files.length - failed.length;
      this.files = this.files.filter((f) => names.has(f.name));
      if (saved > 0) this.dispatchEvent(new CustomEvent(ARTIFACTS_SAVED));
      throw new Error(`${saved > 0 ? `${count(saved, ARTIFACT)} saved. ` : ""}${failed.map((f) => `${f.name}: ${f.error}`).join(" ")}`);
    }
    return out.length === 1 ? `${out[0].name} is in your library` : `${count(out.length, ARTIFACT)} are in your library`;
  }

  async submit(): Promise<void> {
    if (this.busy || this.invalid) return;
    const t = this.task;
    const name = this.name.trim();
    this.busy = true;
    this.error = "";
    try {
      let title: string;
      if (t.kind === "upload") title = await this.upload();
      else if (t.kind === "edit") {
        await artifactSave({ id: t.entry.id, name, given: this.given, path: this.files[0]?.path ?? null });
        title = `${name} saved`;
      } else {
        await sandboxArtifactKeep({ sandbox: t.sandbox, path: t.path, output: t.output, name, given: this.given, replace: false });
        title = `${name} is in your library`;
      }
      this.open = false;
      notify({ tone: "success", title, source: ARTIFACTS_SOURCE });
      this.dispatchEvent(new CustomEvent(ARTIFACTS_SAVED));
    } catch (err) {
      this.error = errorText(err);
    } finally {
      this.busy = false;
    }
  }

  private enter(e: KeyboardEvent): void {
    if (e.key !== "Enter" || e.isComposing || e.keyCode === 229) return;
    e.preventDefault();
    void this.submit();
  }

  private renderName() {
    return html`<nsb-row label="Name" help="What agents see as the file's name">
      <nsb-text-field
        class="name"
        mono
        autofocus
        label="Name"
        ${fieldRules({ ...RULES.artifactName, validate: () => this.nameError() })}
        .value=${live(this.name)}
        @input=${(e: CustomEvent<ValueDetail>) => {
          this.name = e.detail.value;
          this.error = "";
        }}
        @keydown=${(e: KeyboardEvent) => this.enter(e)}
      ></nsb-text-field>
    </nsb-row>`;
  }

  private renderGiven() {
    return html`<nsb-given-field .value=${this.given} @change=${(e: CustomEvent<Given>) => (this.given = e.detail)}></nsb-given-field>`;
  }

  private renderFiles(multiple: boolean) {
    return html`<nsb-file-picker
      ?multiple=${multiple}
      .files=${this.files}
      .busy=${this.busy}
      .hint=${SIZE_HINT}
      .about=${(f: ChosenFile) => (multiple && this.have.includes(f.name) ? "replaces yours" : "")}
      @change=${(e: CustomEvent<ChosenFile[]>) => {
        this.files = e.detail;
        this.error = "";
      }}
    ></nsb-file-picker>`;
  }

  private renderBody() {
    const t = this.task;
    if (t.kind === "upload") {
      return html`${this.renderFiles(true)} ${this.allReplace ? html`<p class="stays">Who gets them stays as it is.</p>` : this.renderGiven()}`;
    }
    if (t.kind === "edit") {
      return html`${this.renderName()} ${this.renderGiven()}
        <p class="lab">Another file in its place (now ${fileSize(t.entry.size)}). Sandboxes that have it keep their copy until you update it there.</p>
        ${this.renderFiles(false)}`;
    }
    return html`${this.renderName()} ${this.renderGiven()}`;
  }

  render() {
    const t = this.task;
    const heading = t.kind === "upload" ? "Upload artifacts" : t.kind === "edit" ? `Edit ${t.entry.name}` : "Keep in library";
    const action = t.kind === "edit" ? "Save" : t.kind === "keep" ? "Keep" : this.files.length > 1 ? `Upload ${this.files.length} files` : "Upload";
    const about =
      t.kind === "upload"
        ? "They are copied into the library on this computer."
        : t.kind === "keep"
          ? t.output !== null
            ? "An agent made this file. Agents that get it read it, so look at it before you give it to others."
            : "The file is copied into the library on this computer."
          : nothing;
    return html`<nsb-dialog heading=${heading} ?persistent=${this.busy} .open=${this.open} @close=${(e: Event) => e.target === e.currentTarget && (this.open = false)}>
      ${about}
      <div slot="body">
        ${this.open ? this.renderBody() : nothing} ${this.error ? html`<div class="notice in-form" role="alert">${this.error}</div>` : nothing}
      </div>
      <nsb-button slot="actions" data-close="cancel" ?disabled=${this.busy}>Cancel</nsb-button>
      <nsb-button slot="actions" variant="filled" ?loading=${this.busy} ?disabled=${this.busy || this.invalid} @click=${() => void this.submit()}>${action}</nsb-button>
    </nsb-dialog>`;
  }
}

customElements.define("nsb-artifact-dialog", NsbArtifactDialog);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-artifact-dialog": NsbArtifactDialog;
  }
}
