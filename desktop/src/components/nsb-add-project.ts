import { LitElement, css, html, nothing } from "lit";
import { live } from "lit/directives/live.js";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import type { CopyProgress } from "../ipc/bindings/CopyProgress";
import type { RepoChoice } from "../ipc/bindings/RepoChoice";
import { projectAdd, projectCopy, projectCopyCancel, projectRepositories, toApiError } from "../ipc/client";
import { errorText } from "../errors";
import { projectName } from "../projects";
import { RULES, fieldRules, gitAddressName, problem } from "../validation";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/combobox";
import type { ComboboxOption } from "@nanosandbox/ui/combobox";
import "@nanosandbox/ui/dialog";
import "@nanosandbox/ui/progress";
import "@nanosandbox/ui/row";
import "@nanosandbox/ui/segmented";
import type { SegmentedOption } from "@nanosandbox/ui/segmented";
import "@nanosandbox/ui/text-field";

interface Form {
  address: string;
  branch: string;
  /** The project's name; null while it follows the address. */
  name: string | null;
}

const EMPTY: Form = { address: "", branch: "", name: null };

/** Each copy's number, for Cancel. */
let copies = 0;

type From = "folder" | "git";
const FROM: SegmentedOption[] = [
  { value: "folder", label: "Local folder" },
  { value: "git", label: "Git repository" }
];

/**
 * Add project: from a folder on this computer or from a Git repository; with
 * `project`, only a repository, for that project. A folder is chosen with the
 * system's picker. A repository has its address (typed, or one of the user's
 * own on GitHub, picked from what the GitHub CLI lists), the branch to start from and
 * the project's name (the repository's, until it is changed). Add copies the
 * repository (`project_copy`) and shows how far it is; Cancel stops it, and
 * nothing of it stays. An error stays in the dialog. Fires `nsb-close`, and
 * `nsb-folder-added` (detail: its path) or `nsb-repository-added` (detail: a
 * `CopiedProject`) when it is there.
 */
export class NsbAddProject extends LitElement {
  static properties = {
    open: { type: Boolean },
    project: { attribute: false },
    from: { state: true },
    folder: { state: true },
    form: { state: true },
    copying: { state: true },
    progress: { state: true },
    error: { state: true },
    repositories: { state: true }
  };

  open = false;
  /** The path of the project that gets it; null makes a project of it. */
  project: string | null = null;
  from: From = "folder";
  /** The chosen folder. */
  folder = "";
  form: Form = EMPTY;
  /** The number of the copy that runs. */
  copying: number | null = null;
  progress: CopyProgress | null = null;
  error = "";
  /** The user's repositories; null when there is no GitHub CLI signed in, undefined while not known. */
  repositories: RepoChoice[] | null | undefined = undefined;
  /** They are asked for once each time the dialog is open. */
  private asked = false;

  static styles = css`
    nsb-dialog {
      --dialog-width: 560px;
    }
    nsb-segmented {
      display: flex;
      margin-bottom: 8px;
    }
    .picked {
      display: flex;
      align-items: center;
      justify-content: flex-end;
      gap: 12px;
      min-width: 0;
    }
    .picked span {
      overflow: hidden;
      text-overflow: ellipsis;
      white-space: nowrap;
      color: var(--text-muted);
      font: var(--fs-xs) var(--mono);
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
    .going {
      display: flex;
      flex-direction: column;
      gap: 6px;
      padding: 12px 0 2px;
      font-size: var(--fs-sm);
      color: var(--text-muted);
      font-variant-numeric: tabular-nums;
    }
  `;

  protected willUpdate(changed: Map<string, unknown>): void {
    if (!this.open) return;
    if (!changed.has("open")) {
      if (this.git && !this.asked) void this.listRepositories();
      return;
    }
    this.from = "folder";
    this.folder = "";
    this.form = EMPTY;
    this.error = "";
    this.asked = false;
    if (this.git) void this.listRepositories();
  }

  /** Read them; a failure leaves the address to be typed. */
  private async listRepositories(): Promise<void> {
    this.asked = true;
    try {
      this.repositories = await projectRepositories();
    } catch (err) {
      console.warn(`nanosb: could not list the repositories: ${toApiError(err).message}`);
    }
  }

  private options(): ComboboxOption[] {
    return (this.repositories ?? []).map((r) => ({ value: r.address, label: r.name, detail: r.private ? "Private" : undefined }));
  }

  private addressHelp(): string {
    if (this.repositories === null) return "https or ssh. To pick from your own, sign in with gh auth login";
    return this.repositories?.length ? "Pick one of yours, or type https or ssh" : "https or ssh";
  }

  private get name(): string {
    return this.form.name ?? gitAddressName(this.form.address);
  }

  private patch(p: Partial<Form>): void {
    this.form = { ...this.form, ...p };
    this.error = "";
  }

  private get git(): boolean {
    return this.project !== null || this.from === "git";
  }

  private blocked(): boolean {
    if (!this.git) return this.folder === "";
    const { address, branch } = this.form;
    return problem(address.trim(), RULES.gitAddress) !== "" || problem(branch.trim(), RULES.branch) !== "" || this.name.trim() === "" || problem(this.name.trim(), RULES.name) !== "";
  }

  private fire<T>(name: string, detail: T): void {
    this.dispatchEvent(new CustomEvent<T>(name, { detail, bubbles: true, composed: true }));
  }

  private async submit(): Promise<void> {
    if (this.copying !== null || this.blocked()) return;
    if (!this.git) return this.addFolder();
    const id = (this.copying = ++copies);
    this.progress = null;
    this.error = "";
    try {
      const copied = await projectCopy(id, this.form.address.trim(), this.name.trim(), this.form.branch.trim() || null, this.project, (p) => (this.progress = p));
      if (copied !== null) this.fire("nsb-repository-added", copied);
    } catch (err) {
      this.error = errorText(err);
    } finally {
      this.copying = null;
    }
  }

  private async choose(): Promise<void> {
    this.error = "";
    try {
      const picked = await openDialog({ directory: true, multiple: false, title: "Choose the project folder" });
      if (typeof picked === "string") this.folder = picked;
    } catch (err) {
      this.error = errorText(err);
    }
  }

  private async addFolder(): Promise<void> {
    try {
      await projectAdd(this.folder);
      this.fire("nsb-folder-added", this.folder);
    } catch (err) {
      this.error = errorText(err);
    }
  }

  /** Stop the copy that runs; else close. */
  private cancel(): void {
    if (this.copying === null) this.fire("nsb-close", null);
    else projectCopyCancel(this.copying).catch((err: unknown) => (this.error = errorText(err)));
  }

  private enter(e: KeyboardEvent): void {
    if (e.key !== "Enter") return;
    e.preventDefault();
    void this.submit();
  }

  private renderProgress() {
    if (this.copying === null) return nothing;
    const step = this.progress?.step ?? "Connecting";
    const percent = this.progress?.percent ?? undefined;
    return html`<div class="going">
      <span role="status">${step}…${percent === undefined ? "" : ` ${percent}%`}</span>
      <nsb-progress label=${step} .value=${percent}></nsb-progress>
    </div>`;
  }

  private renderFolder() {
    return html`<nsb-row label="Folder">
      <div class="picked">
        ${this.folder ? html`<span title=${this.folder}>${this.folder}</span>` : nothing}
        <nsb-button @click=${() => void this.choose()}>${this.folder ? "Change" : "Choose folder"}</nsb-button>
      </div>
    </nsb-row>`;
  }

  private renderRepository(busy: boolean) {
    return html`<nsb-row label="Address" help=${this.addressHelp()}>
          <nsb-combobox
            mono
            autofocus
            .options=${this.options()}
            placeholder="https://github.com/owner/repository"
            ${fieldRules(RULES.gitAddress)}
            ?disabled=${busy}
            .value=${live(this.form.address)}
            @input=${(e: CustomEvent<{ value: string }>) => this.patch({ address: e.detail.value })}
            @keydown=${(e: KeyboardEvent) => this.enter(e)}
          ></nsb-combobox>
        </nsb-row>
        <nsb-row label="Branch" help="Sandboxes start from its newest state">
          <nsb-text-field
            mono
            placeholder="Default branch"
            ${fieldRules(RULES.branch)}
            ?disabled=${busy}
            .value=${live(this.form.branch)}
            @input=${(e: CustomEvent<{ value: string }>) => this.patch({ branch: e.detail.value })}
            @keydown=${(e: KeyboardEvent) => this.enter(e)}
          ></nsb-text-field>
        </nsb-row>
        <nsb-row label=${this.project === null ? "Name" : "Folder"} help="Letters, digits, . _ and -">
          <nsb-text-field
            mono
            placeholder="From the address"
            ${fieldRules(RULES.name)}
            ?disabled=${busy}
            .value=${live(this.name)}
            @input=${(e: CustomEvent<{ value: string }>) => this.patch({ name: e.detail.value })}
            @keydown=${(e: KeyboardEvent) => this.enter(e)}
          ></nsb-text-field>
        </nsb-row>`;
  }

  private lead(): string {
    if (!this.git) return "The folder stays where it is. A sandbox works in a clone of it, or in the folder itself when it has no Git.";
    const what =
      this.project === null
        ? "The app keeps a copy on this computer, and each sandbox works in a clone of it."
        : `New sandboxes of ${projectName(this.project)} get it too, and each repository has a folder of its own.`;
    return `${what} It uses the Git sign-in you already have here.`;
  }

  render() {
    const busy = this.copying !== null;
    return html`<nsb-dialog heading=${this.project === null ? "Add project" : "Add repository"} ?persistent=${busy} .open=${this.open} @close=${() => this.fire("nsb-close", null)}>
      ${this.lead()}
      <div slot="body">
        ${this.project === null
          ? html`<nsb-segmented
              label="From"
              .options=${FROM}
              .value=${live(this.from)}
              ?disabled=${busy}
              @change=${(e: CustomEvent<{ value: string }>) => {
                this.from = e.detail.value as From;
                this.error = "";
              }}
            ></nsb-segmented>`
          : nothing}
        ${this.git ? this.renderRepository(busy) : this.renderFolder()}
        ${this.renderProgress()}
        ${this.error !== "" ? html`<div class="notice" role="alert">${this.error}</div>` : nothing}
      </div>
      <nsb-button slot="actions" @click=${() => this.cancel()}>Cancel</nsb-button>
      <nsb-button slot="actions" variant="filled" ?loading=${busy} ?disabled=${busy || this.blocked()} @click=${() => void this.submit()}>Add</nsb-button>
    </nsb-dialog>`;
  }
}

customElements.define("nsb-add-project", NsbAddProject);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-add-project": NsbAddProject;
  }
}
