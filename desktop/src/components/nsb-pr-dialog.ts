import { LitElement, css, html, nothing } from "lit";
import { openUrl } from "@tauri-apps/plugin-opener";
import { live } from "lit/directives/live.js";
import { notify } from "../notices";
import { errorText } from "../errors";
import { RULES, fieldRules, problem } from "../validation";
import { panePrCreate, panePrInfo } from "../ipc/branch";
import type { PrInfo } from "../ipc/bindings/PrInfo";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/checkbox";
import "@nanosandbox/ui/dialog";
import "@nanosandbox/ui/row";
import "@nanosandbox/ui/select";
import "@nanosandbox/ui/switch";
import "@nanosandbox/ui/text-field";

/** The dialog's title and the Create button, by whether `gh` can open the pull request. */
export function prButton(info: PrInfo | null): string {
  return info && !info.gh ? "Push and open on GitHub" : "Create PR";
}

/** The line under the heading: what Create does. */
export function prLead(info: PrInfo): string {
  const where = info.remote ? `origin (${info.remote})` : "origin";
  return info.gh
    ? `Pushes ${info.branch} to ${where} and opens a pull request with gh.`
    : `Pushes ${info.branch} to ${where} and opens GitHub's page for a new pull request. Install the GitHub CLI (gh) and sign in to create it from here.`;
}

/** The checkbox's label for the clone's uncommitted files. */
export function commitFirstLabel(n: number): string {
  return `Commit ${n} uncommitted ${n === 1 ? "file" : "files"} first`;
}

interface Form {
  title: string;
  body: string;
  base: string;
  draft: boolean;
  commitFirst: boolean;
}

/**
 * Create PR (sketch 3j): a kit dialog for a Git repo pane's branch. Opened
 * with `open` and `paneId`, it reads `pane_pr_info` (title and description
 * from the commits, the base branches, origin, gh) and on Create runs
 * `pane_pr_create`: commits the uncommitted files if ticked, moves the
 * branch into the project's repo, pushes it to origin and runs `gh pr
 * create` (else opens the compare page). A notification says what
 * happened, with Open; an error stays in the dialog in git's or gh's words.
 * Fires `nsb-pr-closed` (and `nsb-pr-created` after a success).
 */
export class NsbPrDialog extends LitElement {
  static properties = {
    paneId: { type: Number },
    open: { type: Boolean },
    info: { state: true },
    form: { state: true },
    busy: { state: true },
    error: { state: true },
    tried: { state: true }
  };

  paneId = -1;
  open = false;
  info: PrInfo | null = null;
  form: Form = { title: "", body: "", base: "", draft: false, commitFirst: true };
  busy = false;
  error = "";
  tried = false;
  private seq = 0;

  static styles = css`
    nsb-dialog {
      --dialog-width: 560px;
    }
    .notice {
      margin: 8px 0 0;
      padding: 6px 10px;
      border-radius: 6px;
      font-size: 12px;
      line-height: 1.45;
      overflow-wrap: anywhere;
      white-space: pre-wrap;
    }
    .notice.err {
      background: rgba(241, 76, 76, 0.08);
      color: var(--err);
    }
    .notice.warn {
      background: rgba(252, 211, 77, 0.08);
      color: var(--warn);
    }
    .lead {
      margin: 0;
    }
  `;

  protected willUpdate(changed: Map<string, unknown>): void {
    if (changed.has("open") && this.open) void this.load();
  }

  private async load(): Promise<void> {
    const seq = ++this.seq;
    this.info = null;
    this.error = "";
    this.tried = false;
    this.busy = false;
    try {
      const info = await panePrInfo(this.paneId);
      if (seq !== this.seq) return;
      this.info = info;
      this.form = { title: info.title, body: info.body, base: info.base_name, draft: false, commitFirst: info.commit_first };
    } catch (err) {
      if (seq === this.seq) this.error = errorText(err);
    }
  }

  private patch(p: Partial<Form>): void {
    this.form = { ...this.form, ...p };
    this.error = "";
  }

  private titleError(): string {
    return this.tried || this.form.title !== "" ? problem(this.form.title.trim(), RULES.prTitle) : "";
  }

  private close(): void {
    this.seq++;
    this.dispatchEvent(new CustomEvent("nsb-pr-closed", { bubbles: true, composed: true }));
  }

  private async submit(): Promise<void> {
    this.tried = true;
    const info = this.info;
    if (!info || info.problem || this.titleError() !== "" || this.busy) return;
    this.busy = true;
    this.error = "";
    const f = this.form;
    try {
      const r = await panePrCreate(this.paneId, {
        title: f.title.trim(),
        body: f.body,
        base: f.base,
        draft: f.draft,
        commit_first: f.commitFirst,
        branch: info.branch,
        head: info.review.head,
        uncommitted_state: info.review.uncommitted_state,
        new_branch: info.new_branch,
        confirmed: []
      });
      notify(
        r.created
          ? { tone: "success", title: `Pull request created for ${info.branch}`, action: { label: "Open", run: () => void openUrl(r.url) }, source: "workspace-drawer" }
          : { tone: "info", title: `${info.branch} pushed: finish the pull request on GitHub`, detail: r.url, source: "workspace-drawer" }
      );
      this.dispatchEvent(new CustomEvent("nsb-pr-created", { detail: r, bubbles: true, composed: true }));
      this.close();
    } catch (err) {
      this.error = errorText(err);
    } finally {
      this.busy = false;
    }
  }

  private renderBody(info: PrInfo) {
    const f = this.form;
    return html`<div slot="body">
      <nsb-row label="Title">
        <nsb-text-field
          label="Title"
          autofocus
          ${fieldRules(RULES.prTitle)}
          .value=${live(f.title)}
          .error=${this.titleError()}
          @input=${(e: CustomEvent<{ value: string }>) => this.patch({ title: e.detail.value })}
        ></nsb-text-field>
      </nsb-row>
      <nsb-row label="Description" help="Markdown">
        <nsb-text-field
          label="Description"
          multiline
          rows="5"
          ${fieldRules(RULES.prBody)}
          .value=${live(f.body)}
          @input=${(e: CustomEvent<{ value: string }>) => this.patch({ body: e.detail.value })}
        ></nsb-text-field>
      </nsb-row>
      <nsb-row label="Base branch" help="Where the changes should go">
        <nsb-select
          label="Base branch"
          mono
          .options=${info.bases.map((b) => ({ value: b, label: b }))}
          .value=${live(f.base)}
          @change=${(e: CustomEvent<{ value: string }>) => this.patch({ base: e.detail.value })}
        ></nsb-select>
      </nsb-row>
      ${info.gh
        ? html`<nsb-row label="Draft" help="Open it as a draft pull request">
            <nsb-switch label="Draft" .checked=${live(f.draft)} @change=${(e: CustomEvent<{ checked: boolean }>) => this.patch({ draft: e.detail.checked })}></nsb-switch>
          </nsb-row>`
        : nothing}
      ${info.uncommitted > 0
        ? html`<nsb-row label=${commitFirstLabel(info.uncommitted)} help="Off leaves them out of the pull request">
            <nsb-checkbox
              label=${commitFirstLabel(info.uncommitted)}
              .checked=${live(f.commitFirst)}
              @change=${(e: CustomEvent<{ checked: boolean }>) => this.patch({ commitFirst: e.detail.checked })}
            ></nsb-checkbox>
          </nsb-row>`
        : nothing}
      ${info.problem ? html`<p class="notice warn" role="note">${info.problem}</p>` : nothing}
      ${this.error ? html`<p class="notice err" role="alert">${this.error}</p>` : nothing}
    </div>`;
  }

  render() {
    const info = this.info;
    const blocked = !info || info.problem !== null || problem(this.form.title.trim(), RULES.prTitle) !== "";
    return html`<nsb-dialog
      heading="Create pull request"
      ?persistent=${this.busy}
      .open=${this.open}
      @close=${(e: Event) => e.target === e.currentTarget && this.close()}
    >
      ${info ? html`<p class="lead">${prLead(info)}</p>` : this.error ? nothing : html`<p class="lead" role="status">Reading the branch…</p>`}
      ${info ? this.renderBody(info) : this.error ? html`<div slot="body"><p class="notice err" role="alert">${this.error}</p></div>` : nothing}
      <nsb-button slot="actions" data-close="cancel" ?disabled=${this.busy}>Cancel</nsb-button>
      <nsb-button slot="actions" variant="filled" ?loading=${this.busy} ?disabled=${blocked} @click=${() => void this.submit()}>${prButton(info)}</nsb-button>
    </nsb-dialog>`;
  }
}

customElements.define("nsb-pr-dialog", NsbPrDialog);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-pr-dialog": NsbPrDialog;
  }
}
