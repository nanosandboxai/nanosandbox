import { LitElement, css, html, nothing } from "lit";
import { openUrl } from "@tauri-apps/plugin-opener";
import { live } from "lit/directives/live.js";
import { notify } from "../notices";
import { errorText } from "../errors";
import { RULES, fieldRules, problem } from "../validation";
import { addonChoose, addonLook, addonPullRequest } from "../ipc/client";
import type { AddOnPrPlan } from "../ipc/bindings/AddOnPrPlan";
import type { AddOnPullRequest } from "../ipc/bindings/AddOnPullRequest";
import type { PlaceRow } from "../places";
import { commitFirstLabel } from "./nsb-pr-dialog";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/checkbox";
import "@nanosandbox/ui/dialog";
import "@nanosandbox/ui/disclosure";
import "@nanosandbox/ui/row";
import "@nanosandbox/ui/switch";
import "@nanosandbox/ui/text-field";

/** What is made: a new pull request, more commits for the one that is there, or only a push. */
export type PrKind = "new" | "more" | "push";

export function prKind(plan: AddOnPrPlan): PrKind {
  if (plan.by_hand) return "push";
  return plan.before?.number ? "more" : "new";
}

const HEADING = { new: "Create pull request", more: "Push to pull request", push: "Push your branch" } as const;

/** The line under the heading: where the work goes, and as whom. */
export function placePrLead(plan: AddOnPrPlan, place: string): string {
  const kind = prKind(plan);
  const as = plan.account ? ` as ${plan.account}` : "";
  if (kind === "more") return `${place} pushes to ${plan.before?.branch} in ${plan.repository}${as}. Pull request #${plan.before?.number} gets the new commits.`;
  if (kind === "push") return `${place} pushes to ${plan.before ? plan.before.branch : "a new branch"} in ${plan.repository}${as}. You open the pull request there.`;
  return `${place} pushes to a new branch in ${plan.repository}${as} and opens a pull request into ${plan.into}.`;
}

interface Form {
  title: string;
  text: string;
  branch: string;
  draft: boolean;
  commitFirst: boolean;
  message: string;
  name: string;
  email: string;
}

const EMPTY: Form = { title: "", text: "", branch: "", draft: false, commitFirst: true, message: "", name: "", email: "" };

/**
 * Create PR for a repository in a sandbox of one of the add-on's places: the
 * look of `nsb-pr-dialog`, which is for this computer's. The place says what
 * the pull request would hold and pushes with the login that the person gave
 * it; without one the dialog has the button that opens its page, and reads
 * again when the window is back in front. Fires `nsb-pr-closed`, and
 * `nsb-pr-created` after a success.
 */
export class NsbPlacePrDialog extends LitElement {
  static properties = {
    row: { attribute: false },
    repository: {},
    open: { type: Boolean },
    got: { state: true },
    form: { state: true },
    busy: { state: true },
    error: { state: true },
    tried: { state: true }
  };

  row: PlaceRow | null = null;
  /** Its folder in the sandbox. */
  repository = "";
  open = false;
  got: AddOnPullRequest | null = null;
  form: Form = EMPTY;
  busy = false;
  error = "";
  tried = false;
  private seq = 0;

  static styles = css`
    nsb-dialog {
      --dialog-width: 560px;
    }
    .lead {
      margin: 0;
      overflow-wrap: anywhere;
    }
    .notice {
      margin: 8px 0 0;
      padding: 6px 10px;
      border-radius: var(--radius-sm);
      font-size: var(--fs-sm);
      line-height: 1.45;
      overflow-wrap: anywhere;
    }
    .notice.err {
      background: rgba(var(--err-rgb), 0.08);
      color: var(--err);
    }
    .notice.warn {
      background: rgba(var(--warn-rgb), 0.08);
      color: var(--warn);
    }
    .commits {
      margin: 0;
      padding: 4px 0;
      list-style: none;
      font-size: var(--fs-sm);
    }
    .commits li {
      overflow: hidden;
      padding: 2px 0;
      text-overflow: ellipsis;
      white-space: nowrap;
    }
    .small {
      margin: 0;
      font-size: var(--fs-xs);
      color: var(--text-muted);
    }
  `;

  private readonly onFocus = () => {
    // Back from the page where the login was given.
    if (this.open && this.got?.problem && this.got.give) void this.load();
  };

  connectedCallback(): void {
    super.connectedCallback();
    window.addEventListener("focus", this.onFocus);
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    window.removeEventListener("focus", this.onFocus);
    this.seq++;
  }

  protected willUpdate(changed: Map<string, unknown>): void {
    if (changed.has("open") && this.open) {
      this.form = EMPTY;
      void this.load();
    }
  }

  /** Read what it would hold. What was typed stays. */
  async load(): Promise<void> {
    const row = this.row;
    if (!row) return;
    const seq = ++this.seq;
    this.got = null;
    this.error = "";
    this.tried = false;
    try {
      const seen = await addonLook(row.place.id, row.box.id, { do: "pull_request", repository: this.repository });
      if (seq !== this.seq || seen.is !== "pull_request") return;
      const plan = seen.plan;
      const was = this.form;
      if (plan) {
        this.form = {
          ...was,
          title: was.title || (plan.commits[0] ?? "").slice(0, 250),
          branch: plan.before?.branch ?? (was.branch || plan.branch),
          name: was.name || seen.name,
          email: was.email || seen.email
        };
      }
      this.got = seen;
    } catch (err) {
      if (seq === this.seq) this.error = errorText(err);
    }
  }

  private patch(p: Partial<Form>): void {
    this.form = { ...this.form, ...p };
    this.error = "";
  }

  private commits(plan: AddOnPrPlan): boolean {
    return plan.uncommitted > 0 && this.form.commitFirst;
  }

  /** What is wrong with each field. */
  private wrong(plan: AddOnPrPlan) {
    const f = this.form;
    const commit = this.commits(plan);
    const kind = prKind(plan);
    return {
      title: kind === "new" ? problem(f.title.trim(), RULES.placePrTitle) : "",
      text: kind === "new" ? problem(f.text, RULES.placePrBody) : "",
      branch: plan.before ? "" : problem(f.branch.trim(), RULES.newBranch),
      message: commit ? problem(f.message.trim(), RULES.commitMessage) : "",
      name: commit ? problem(f.name.trim(), RULES.authorName) : "",
      email: commit ? problem(f.email.trim(), RULES.authorEmail) : ""
    };
  }

  private nothingToSend(plan: AddOnPrPlan): boolean {
    return plan.commits.length === 0 && !this.commits(plan);
  }

  private close(): void {
    this.seq++;
    this.dispatchEvent(new CustomEvent("nsb-pr-closed"));
  }

  private async submit(): Promise<void> {
    this.tried = true;
    const [row, plan] = [this.row, this.got?.plan];
    if (!row || !plan || this.busy || this.nothingToSend(plan)) return;
    if (Object.values(this.wrong(plan)).some((w) => w !== "")) return;
    const kind = prKind(plan);
    const f = this.form;
    this.busy = true;
    this.error = "";
    try {
      const made = await addonPullRequest(row.place.id, row.box.id, {
        repository: this.repository,
        branch: f.branch.trim(),
        title: kind === "new" ? f.title.trim() : "",
        text: kind === "new" ? f.text : "",
        draft: kind === "new" && f.draft,
        commit: this.commits(plan) ? { message: f.message.trim(), name: f.name.trim(), email: f.email.trim() } : null
      });
      const { page } = made;
      const title = kind === "new" && made.number ? `Pull request created for ${made.branch}` : made.number ? `Pushed to pull request #${made.number}` : `${made.branch} pushed: open the pull request there`;
      notify({ tone: made.number ? "success" : "info", title, ...(page ? { action: { label: "Open", run: () => void openUrl(page) } } : {}), source: "workspace-drawer" });
      this.dispatchEvent(new CustomEvent("nsb-pr-created"));
      this.close();
    } catch (err) {
      this.error = errorText(err);
    } finally {
      this.busy = false;
    }
  }

  private renderCommits(plan: AddOnPrPlan) {
    const n = plan.commits.length;
    if (n === 0) return nothing;
    return html`<nsb-disclosure heading=${`${n}${plan.more ? "+" : ""} new ${n === 1 && !plan.more ? "commit" : "commits"}`} ?open=${n <= 8}>
      <ul class="commits">${plan.commits.map((c) => html`<li title=${c}>${c}</li>`)}</ul>
    </nsb-disclosure>`;
  }

  private renderPlan(plan: AddOnPrPlan) {
    const f = this.form;
    const wrong = this.wrong(plan);
    const kind = prKind(plan);
    const said = (part: keyof typeof wrong, typed: string) => (this.tried || typed !== "" ? wrong[part] : "");
    const value = (e: CustomEvent<{ value: string }>) => e.detail.value;
    const label = commitFirstLabel(plan.uncommitted);
    return html`<div slot="body">
      ${this.renderCommits(plan)}
      ${plan.uncommitted > 0
        ? html`<nsb-row label=${label} help="Off leaves ${plan.uncommitted === 1 ? "it" : "them"} out">
              <nsb-checkbox label=${label} .checked=${live(f.commitFirst)} @change=${(e: CustomEvent<{ checked: boolean }>) => this.patch({ commitFirst: e.detail.checked })}></nsb-checkbox>
            </nsb-row>
            ${f.commitFirst
              ? html`<nsb-row label="Commit message">
                    <nsb-text-field label="Commit message" ${fieldRules(RULES.commitMessage)} .value=${live(f.message)} .error=${said("message", f.message)} @input=${(e: CustomEvent<{ value: string }>) => this.patch({ message: value(e) })}></nsb-text-field>
                  </nsb-row>
                  <nsb-row label="Author">
                    <nsb-text-field label="Author" ${fieldRules(RULES.authorName)} .value=${live(f.name)} .error=${said("name", f.name)} @input=${(e: CustomEvent<{ value: string }>) => this.patch({ name: value(e) })}></nsb-text-field>
                  </nsb-row>
                  <nsb-row label="Author's email" help="Everybody who can read the repository sees it">
                    <nsb-text-field label="Author's email" ${fieldRules(RULES.authorEmail)} .value=${live(f.email)} .error=${said("email", f.email)} @input=${(e: CustomEvent<{ value: string }>) => this.patch({ email: value(e) })}></nsb-text-field>
                  </nsb-row>`
              : nothing}`
        : nothing}
      ${kind === "new"
        ? html`<nsb-row label="Title">
              <nsb-text-field label="Title" autofocus ${fieldRules(RULES.placePrTitle)} .value=${live(f.title)} .error=${said("title", f.title)} @input=${(e: CustomEvent<{ value: string }>) => this.patch({ title: value(e) })}></nsb-text-field>
            </nsb-row>
            <nsb-row label="Description" help="Markdown">
              <nsb-text-field label="Description" multiline rows="4" ${fieldRules(RULES.placePrBody)} .value=${live(f.text)} .error=${said("text", f.text)} @input=${(e: CustomEvent<{ value: string }>) => this.patch({ text: value(e) })}></nsb-text-field>
            </nsb-row>`
        : nothing}
      ${plan.before
        ? nothing
        : html`<nsb-row label="New branch">
            <nsb-text-field label="New branch" mono ${fieldRules(RULES.newBranch)} .value=${live(f.branch)} .error=${said("branch", f.branch)} @input=${(e: CustomEvent<{ value: string }>) => this.patch({ branch: value(e) })}></nsb-text-field>
          </nsb-row>`}
      ${kind === "new"
        ? html`<nsb-row label="Draft" help="Open it as a draft pull request">
            <nsb-switch label="Draft" .checked=${live(f.draft)} @change=${(e: CustomEvent<{ checked: boolean }>) => this.patch({ draft: e.detail.checked })}></nsb-switch>
          </nsb-row>`
        : nothing}
      ${this.nothingToSend(plan) ? html`<p class="notice warn" role="note">There is nothing new to send.</p>` : nothing}
      ${this.error ? html`<p class="notice err" role="alert">${this.error}</p>` : nothing}
    </div>`;
  }

  render() {
    const { got, row } = this;
    const plan = got?.plan ?? null;
    const kind = plan ? prKind(plan) : "new";
    const give = got?.give ?? null;
    return html`<nsb-dialog heading=${HEADING[kind]} ?persistent=${this.busy} .open=${this.open} @close=${(e: Event) => e.target === e.currentTarget && this.close()}>
      ${plan && row
        ? html`<p class="lead">${placePrLead(plan, row.place.name)}</p>${this.renderPlan(plan)}`
        : got?.problem
          ? html`<div slot="body"><p class="notice warn" role="note">${got.problem}</p></div>`
          : this.error
            ? html`<div slot="body"><p class="notice err" role="alert">${this.error}</p></div>`
            : html`<p class="lead" role="status">Reading the repository…</p>`}
      <nsb-button slot="actions" data-close="cancel" ?disabled=${this.busy}>Cancel</nsb-button>
      ${got?.problem || (this.error && !plan) ? html`<nsb-button slot="actions" @click=${() => void this.load()}>Look again</nsb-button>` : nothing}
      ${give ? html`<nsb-button slot="actions" variant="filled" @click=${() => void addonChoose(give.item).catch((err: unknown) => (this.error = errorText(err)))}>${give.label}</nsb-button>` : nothing}
      ${plan ? html`<nsb-button slot="actions" variant="filled" ?loading=${this.busy} ?disabled=${this.busy || this.nothingToSend(plan)} @click=${() => void this.submit()}>${kind === "new" ? "Create PR" : "Push"}</nsb-button>` : nothing}
    </nsb-dialog>`;
  }
}

customElements.define("nsb-place-pr-dialog", NsbPlacePrDialog);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-place-pr-dialog": NsbPlacePrDialog;
  }
}
