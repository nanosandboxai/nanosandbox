import { LitElement, css, html, nothing } from "lit";
import { live } from "lit/directives/live.js";
import type { CopyProgress } from "../ipc/bindings/CopyProgress";
import { projectCopy, projectCopyCancel } from "../ipc/client";
import { errorText } from "../errors";
import { projectName } from "../projects";
import { RULES, fieldRules, gitAddressName, problem } from "../validation";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/dialog";
import "@nanosandbox/ui/progress";
import "@nanosandbox/ui/row";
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

/**
 * Add a Git repository as a project, or to `project`: its address, the branch to start from and
 * the project's name (the repository's, until it is changed). Add copies the
 * repository (`project_copy`) and shows how far it is; Cancel stops it, and
 * nothing of it stays. An error stays in the dialog. Fires `nsb-close`, and
 * `nsb-repository-added` (detail: a `CopiedProject`) when it is there.
 */
export class NsbRepositoryDialog extends LitElement {
  static properties = {
    open: { type: Boolean },
    project: { attribute: false },
    form: { state: true },
    copying: { state: true },
    progress: { state: true },
    error: { state: true }
  };

  open = false;
  /** The path of the project that gets it; null makes a project of it. */
  project: string | null = null;
  form: Form = EMPTY;
  /** The number of the copy that runs. */
  copying: number | null = null;
  progress: CopyProgress | null = null;
  error = "";

  static styles = css`
    nsb-dialog {
      --dialog-width: 560px;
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
    if (!changed.has("open") || !this.open) return;
    this.form = EMPTY;
    this.error = "";
  }

  private get name(): string {
    return this.form.name ?? gitAddressName(this.form.address);
  }

  private patch(p: Partial<Form>): void {
    this.form = { ...this.form, ...p };
    this.error = "";
  }

  private blocked(): boolean {
    const { address, branch } = this.form;
    return problem(address.trim(), RULES.gitAddress) !== "" || problem(branch.trim(), RULES.branch) !== "" || this.name.trim() === "" || problem(this.name.trim(), RULES.name) !== "";
  }

  private fire<T>(name: string, detail: T): void {
    this.dispatchEvent(new CustomEvent<T>(name, { detail, bubbles: true, composed: true }));
  }

  private async submit(): Promise<void> {
    if (this.copying !== null || this.blocked()) return;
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

  render() {
    const busy = this.copying !== null;
    return html`<nsb-dialog heading="Add a Git repository" ?persistent=${busy} .open=${this.open} @close=${() => this.fire("nsb-close", null)}>
      ${this.project === null
        ? "The app keeps a copy on this computer, and each sandbox works in a clone of it."
        : `New sandboxes of ${projectName(this.project)} get it too, and each repository has a folder of its own.`}
      It uses the Git sign-in you already have here.
      <div slot="body">
        <nsb-row label="Address" help="https or ssh">
          <nsb-text-field
            mono
            autofocus
            placeholder="https://github.com/owner/repository"
            ${fieldRules(RULES.gitAddress)}
            ?disabled=${busy}
            .value=${live(this.form.address)}
            @input=${(e: CustomEvent<{ value: string }>) => this.patch({ address: e.detail.value })}
            @keydown=${(e: KeyboardEvent) => this.enter(e)}
          ></nsb-text-field>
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
        </nsb-row>
        ${this.renderProgress()}
        ${this.error !== "" ? html`<div class="notice" role="alert">${this.error}</div>` : nothing}
      </div>
      <nsb-button slot="actions" @click=${() => this.cancel()}>Cancel</nsb-button>
      <nsb-button slot="actions" variant="filled" ?loading=${busy} ?disabled=${busy || this.blocked()} @click=${() => void this.submit()}>Add</nsb-button>
    </nsb-dialog>`;
  }
}

customElements.define("nsb-repository-dialog", NsbRepositoryDialog);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-repository-dialog": NsbRepositoryDialog;
  }
}
