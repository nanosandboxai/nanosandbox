import { LitElement, css, html, nothing } from "lit";
import { openUrl } from "@tauri-apps/plugin-opener";
import { live } from "lit/directives/live.js";
import { notify } from "../notices";
import { errorText } from "../errors";
import { RULES, fieldRules, problem } from "../validation";
import { panePrCreate, panePrInfo } from "../ipc/branch";
import type { Doubt } from "../ipc/bindings/Doubt";
import { paneLookNow } from "../ipc/client";
import type { PrInfo } from "../ipc/bindings/PrInfo";
import { counts, statusName } from "../changed-files";
import { shortPath } from "../path-parts";
import { pathStyles } from "./path.styles";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/checkbox";
import "@nanosandbox/ui/dialog";
import "@nanosandbox/ui/disclosure";
import "@nanosandbox/ui/row";
import "@nanosandbox/ui/select";
import "@nanosandbox/ui/switch";
import "@nanosandbox/ui/text-field";

/** The dialog's title and the Create button, by whether `gh` can open the pull request. */
export function prButton(info: PrInfo | null): string {
  return info && !info.gh ? "Push and open on GitHub" : "Create PR";
}

/** The line under the heading: what Create does, and as whom. A changed address is not named here: the ticks below show it. */
export function prLead(info: PrInfo): string {
  const moved = info.confirm.some((d) => d.kind === "Address");
  const where = info.remote && !moved ? `origin (${info.remote})` : "origin";
  const what = info.on_default ? `${info.branch} as a new branch` : info.branch;
  const stays = info.on_default ? ` The folder stays on ${info.branch}.` : "";
  const who = info.gh_account ? ` git pushes with your own credentials; gh opens it as ${info.gh_account}.` : " git pushes with your own credentials.";
  return info.gh
    ? `Pushes ${what} to ${where} and opens a pull request with gh.${stays}${who}`
    : `Pushes ${what} to ${where} and opens GitHub's page for a new pull request. Install the GitHub CLI (gh) and sign in to create it from here.${stays}${who}`;
}

/** Said while Create waits for the ticks. */
export const TICK_EACH = "Tick each to go on.";

/** The checkbox's label for the uncommitted files. */
export function commitFirstLabel(n: number): string {
  return `Commit ${n} uncommitted ${n === 1 ? "file" : "files"} first`;
}

/** Its help: whose commit it is, and the files. */
export function commitFirstHelp(info: PrInfo): string {
  const r = info.review;
  const more = r.uncommitted_count > r.uncommitted.length ? ` and ${r.uncommitted_count - r.uncommitted.length} more` : "";
  const shown = r.uncommitted.slice(0, 5).join(", ");
  const rest = r.uncommitted.length > 5 ? ` and ${r.uncommitted.length - 5 + (r.uncommitted_count - r.uncommitted.length)} more` : more;
  return `As ${info.commit_as}: ${shown}${rest}. Off leaves ${info.uncommitted === 1 ? "it" : "them"} out of the pull request`;
}

/** What a doubt says, in plain words: a heading, what was, what is now. */
export function doubtText(d: Doubt): { heading: string; was: string | null; now: string | null } {
  const now = d.now;
  switch (d.kind) {
    case "Address":
      return { heading: "The push address changed since the first sandbox", was: `was ${d.before ?? "none"}`, now: `now ${now ?? "none"}` };
    case "LfsServer":
      return { heading: "The server for files in Git LFS changed since the first sandbox", was: `was ${d.before ?? "the remote's own"}`, now: `now ${now ?? "the remote's own"}` };
    case "DefaultBranch":
      return { heading: "The default branch changed since the first sandbox", was: `was ${d.before ?? "none"}`, now: `now ${now ?? "none"}` };
    case "NoEarlierRecord":
      return { heading: "This folder had a sandbox before the app noted where it pushes to", was: null, now: now ? `pushes to ${now}` : null };
    case "BranchExists":
      return { heading: `${now ?? "This branch"} is on GitHub already, and this app didn't push it`, was: null, now: "It is moved forward to these commits." };
    case "FolderHadSandbox":
      return { heading: "A sandbox worked directly in the folder of this project", was: now, now: "Its git settings and hooks may be that agent's." };
  }
}

interface Form {
  title: string;
  body: string;
  base: string;
  draft: boolean;
  commitFirst: boolean;
  /** The pushed branch's name, on the default branch. */
  name: string;
  /** The doubts that are ticked, by index. */
  ticked: Set<number>;
}

/**
 * Create PR (sketch 3j, 3j′): a kit dialog for the branch of a repository of a
 * pane (`repo`). It reads `pane_pr_info`: title and description from the
 * commits, the base branches, origin, gh, and what the push holds as read from
 * the copy the app takes over (`review`: commits, files, files only in the
 * history, uncommitted files). What the app has to be sure of comes first,
 * each with a tick (`confirm`): Create stays off until each is ticked. On the
 * default branch of a folder it asks for the new branch's name. Create runs
 * `pane_pr_create` with the commit that was shown and the list of uncommitted
 * files that was shown: anything newer is refused there ("Look again"), and
 * Look again reads it anew. A notification says what happened, with Open; an
 * error stays in the dialog in git's or gh's words. Fires `nsb-pr-closed` (and
 * `nsb-pr-created` after a success).
 */
export class NsbPrDialog extends LitElement {
  static properties = {
    paneId: { type: Number },
    repo: {},
    draft: { type: Boolean },
    open: { type: Boolean },
    info: { state: true },
    form: { state: true },
    busy: { state: true },
    error: { state: true },
    tried: { state: true }
  };

  paneId = -1;
  repo = "";
  /** Start as a draft (the menu's Create draft PR). */
  draft = false;
  open = false;
  info: PrInfo | null = null;
  form: Form = { title: "", body: "", base: "", draft: false, commitFirst: true, name: "", ticked: new Set() };
  busy = false;
  error = "";
  tried = false;
  private seq = 0;

  static styles = [
    pathStyles,
    css`
    nsb-dialog {
      --dialog-width: 560px;
    }
    .notice {
      margin: 8px 0 0;
      padding: 6px 10px;
      border-radius: var(--radius-sm);
      font-size: var(--fs-sm);
      line-height: 1.45;
      overflow-wrap: anywhere;
      white-space: pre-wrap;
    }
    .notice.err {
      background: rgba(var(--err-rgb), 0.08);
      color: var(--err);
    }
    .notice.warn {
      background: rgba(var(--warn-rgb), 0.08);
      color: var(--warn);
    }
    .lead {
      margin: 0;
    }
    .confirm {
      margin: 0 0 8px;
      padding: 8px 10px;
      border-radius: var(--radius-sm);
      background: rgba(var(--warn-rgb), 0.08);
      font-size: var(--fs-sm);
    }
    .confirm .t {
      color: var(--warn);
      margin-bottom: 4px;
    }
    .confirm .c {
      display: flex;
      gap: 8px;
      align-items: flex-start;
      padding: 4px 0;
    }
    .confirm .w {
      display: flex;
      flex-direction: column;
      gap: 2px;
      min-width: 0;
    }
    .confirm b {
      font-weight: 600;
      color: var(--text);
    }
    .confirm .was,
    .confirm .now {
      font: var(--fs-xs) var(--mono);
      color: var(--text-muted);
      overflow-wrap: anywhere;
    }
    .confirm .now {
      color: var(--text);
    }
    .lfs {
      padding: 2px 0 6px;
      font-size: var(--fs-xs);
      color: var(--text-muted);
    }
    .lfs code {
      font: var(--fs-xs) var(--mono);
      color: var(--text-subtle);
      overflow-wrap: anywhere;
    }
    .pushes {
      padding: 4px 0;
    }
    .cm,
    .f {
      display: flex;
      gap: 8px;
      padding: 2px 0;
      font: var(--fs-sm) var(--mono);
      color: var(--text-muted);
      white-space: nowrap;
      min-width: 0;
    }
    .cm .s {
      overflow: hidden;
      text-overflow: ellipsis;
      color: var(--text);
      font-family: var(--sans);
    }
    .f .st {
      width: 12px;
      font-weight: 600;
      flex: none;
    }
    .st.M,
    .st.R {
      color: var(--warn);
    }
    .st.A {
      color: var(--ok);
    }
    .st.D {
      color: var(--err);
    }
    .f .path {
      color: var(--text);
      flex: 0 1 auto;
    }
    .f .r {
      margin-left: auto;
      flex: none;
    }
    .add {
      color: var(--ok);
    }
    .del {
      color: var(--err);
    }
    .small {
      padding: 4px 0 0;
      font-size: var(--fs-xs);
      color: var(--text-muted);
    }
    .small.warn {
      color: var(--warn);
    }
  `
  ];

  protected willUpdate(changed: Map<string, unknown>): void {
    if (changed.has("open") && this.open) void this.load();
  }

  /** Read what the dialog shows; `keep` keeps what was typed (Look again). */
  async load(keep = false): Promise<void> {
    const seq = ++this.seq;
    const was = this.form;
    this.info = null;
    this.error = "";
    this.tried = false;
    this.busy = false;
    try {
      await paneLookNow(this.paneId);
      const info = await panePrInfo(this.paneId, this.repo);
      if (seq !== this.seq) return;
      this.info = info;
      const fresh = { title: info.title, body: info.body, base: info.base_name, draft: this.draft, commitFirst: info.commit_first, name: info.new_branch ?? "", ticked: new Set<number>() };
      this.form = keep ? { ...fresh, title: was.title, body: was.body, draft: was.draft, name: was.name || fresh.name } : fresh;
    } catch (err) {
      if (seq === this.seq) this.error = errorText(err);
    }
  }

  private patch(p: Partial<Form>): void {
    this.form = { ...this.form, ...p };
    this.error = "";
  }

  private tick(n: number, on: boolean): void {
    const ticked = new Set(this.form.ticked);
    if (on) ticked.add(n);
    else ticked.delete(n);
    this.patch({ ticked });
  }

  private titleError(): string {
    return this.tried || this.form.title !== "" ? problem(this.form.title.trim(), RULES.prTitle) : "";
  }

  private nameError(): string {
    if (!this.info?.on_default) return "";
    const name = this.form.name.trim();
    if (name === "") return this.tried ? "Enter a name for the new branch" : "";
    return problem(name, RULES.branch);
  }

  private close(): void {
    this.seq++;
    this.dispatchEvent(new CustomEvent("nsb-pr-closed", { bubbles: true, composed: true }));
  }

  /** Whether Create may run: all ticked, a name where one is asked, a title. */
  blocked(): boolean {
    const info = this.info;
    if (!info || info.problem !== null || this.busy) return true;
    if (this.form.ticked.size < info.confirm.length) return true;
    if (info.on_default && (this.form.name.trim() === "" || this.nameError() !== "")) return true;
    return problem(this.form.title.trim(), RULES.prTitle) !== "";
  }

  private async submit(): Promise<void> {
    this.tried = true;
    const info = this.info;
    if (!info || this.blocked()) return;
    this.busy = true;
    this.error = "";
    const f = this.form;
    try {
      const r = await panePrCreate(
        this.paneId,
        {
          title: f.title.trim(),
          body: f.body,
          base: f.base,
          draft: f.draft,
          commit_first: f.commitFirst && info.uncommitted > 0,
          branch: info.branch,
          head: info.review.head,
          uncommitted_state: info.review.uncommitted_state,
          new_branch: info.on_default ? f.name.trim() : null,
          confirmed: info.confirm
        },
        this.repo
      );
      const pushed = info.on_default ? f.name.trim() : info.branch;
      notify(
        r.created
          ? { tone: "success", title: `Pull request created for ${pushed}`, action: { label: "Open", run: () => void openUrl(r.url) }, source: "workspace-drawer" }
          : { tone: "info", title: `${pushed} pushed: finish the pull request on GitHub`, detail: r.url, source: "workspace-drawer" }
      );
      this.dispatchEvent(new CustomEvent("nsb-pr-created", { detail: r, bubbles: true, composed: true }));
      this.close();
    } catch (err) {
      this.error = errorText(err);
    } finally {
      this.busy = false;
    }
  }

  private renderConfirm(info: PrInfo) {
    if (info.confirm.length === 0) return nothing;
    return html`<div class="confirm" role="group" aria-label="Make sure these are right">
      <div class="t">Make sure these are right: an earlier sandbox may have changed them.</div>
      ${info.confirm.map((d, n) => {
        const t = doubtText(d);
        return html`<div class="c">
          <nsb-checkbox label=${t.heading} .checked=${live(this.form.ticked.has(n))} @change=${(e: CustomEvent<{ checked: boolean }>) => this.tick(n, e.detail.checked)}></nsb-checkbox>
          <span class="w"><b>${t.heading}</b>${t.was ? html`<span class="was">${t.was}</span>` : nothing}${t.now ? html`<span class="now">${t.now}</span>` : nothing}</span>
        </div>`;
      })}
    </div>`;
  }

  private renderPushes(info: PrInfo) {
    const r = info.review;
    if (r.head === "") return nothing;
    const n = (k: number, one: string, many: string) => `${k} ${k === 1 ? one : many}`;
    const head = `What is pushed · ${n(r.commit_count, "commit", "commits")} · ${n(r.file_count, "file", "files")}`;
    return html`<nsb-disclosure heading=${head} ?open=${r.commits.length + r.files.length <= 12}>
      <div class="pushes">
        ${r.commits.map((c) => html`<div class="cm"><span>${c.id.slice(0, 7)}</span><span class="s" title=${c.subject}>${c.subject}</span></div>`)}
        ${r.commit_count > r.commits.length ? html`<div class="small">and ${r.commit_count - r.commits.length} more commits</div>` : nothing}
        ${r.earlier_commits > 0
          ? html`<div class="small">${n(r.earlier_commits, "commit is", "commits are")} from before the sandbox and not on ${info.base_name} yet: ${r.earlier_commits === 1 ? "it is" : "they are"} pushed too.</div>`
          : nothing}
        ${r.files.map((f) => {
          const { add, del } = counts(f);
          return html`<div class="f">
            <span class="st ${f.status}" title=${statusName(f.status)} aria-label=${statusName(f.status)}>${f.status}</span>${shortPath(f.path)}<span class="sp"></span
            ><span class="r">${add ? html`<span class="add">${add}</span>` : nothing} ${del ? html`<span class="del">${del}</span>` : nothing}</span>
          </div>`;
        })}
        ${r.file_count > r.files.length ? html`<div class="small">and ${r.file_count - r.files.length} more files</div>` : nothing}
        ${r.only_in_history.length > 0
          ? html`<div class="small warn">Only in the history: ${r.only_in_history.join(", ")}${r.only_in_history_count > r.only_in_history.length ? ` and ${r.only_in_history_count - r.only_in_history.length} more` : ""}. ${r.only_in_history_count === 1 ? "A commit has it and a later one undoes that; it is" : "Commits have them and later ones undo that; they are"} pushed all the same.</div>`
          : nothing}
        ${info.lfsconfig ? html`<div class="small warn">The branch changes .lfsconfig: files in Git LFS go to the server from before the sandbox all the same.</div>` : nothing}
      </div>
    </nsb-disclosure>`;
  }

  private renderBody(info: PrInfo) {
    const f = this.form;
    return html`<div slot="body">
      ${this.renderConfirm(info)}
      ${info.lfs_server && !info.confirm.some((d) => d.kind === "LfsServer") ? html`<div class="lfs">Files in Git LFS go to <code>${info.lfs_server}</code></div>` : nothing}
      ${info.other_remote ? html`<p class="notice warn" role="note">The folder's origin is ${info.other_remote} now. This goes to ${info.remote}, which it was when the sandbox was created.</p>` : nothing}
      ${info.on_default
        ? html`<nsb-row label="Branch name" help="On ${info.branch}: the new branch on GitHub">
            <nsb-text-field
              label="Branch name"
              mono
              ${fieldRules(RULES.branch)}
              .value=${live(f.name)}
              .error=${this.nameError()}
              @input=${(e: CustomEvent<{ value: string }>) => this.patch({ name: e.detail.value })}
            ></nsb-text-field>
          </nsb-row>`
        : nothing}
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
          rows="4"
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
      ${this.renderPushes(info)}
      ${info.uncommitted > 0
        ? html`<nsb-row label=${commitFirstLabel(info.uncommitted)} help=${commitFirstHelp(info)}>
            <nsb-checkbox
              label=${commitFirstLabel(info.uncommitted)}
              .checked=${live(f.commitFirst)}
              @change=${(e: CustomEvent<{ checked: boolean }>) => this.patch({ commitFirst: e.detail.checked })}
            ></nsb-checkbox>
          </nsb-row>`
        : nothing}
      ${info.confirm.length > 0 && this.form.ticked.size < info.confirm.length ? html`<p class="small warn" role="note">${TICK_EACH}</p>` : nothing}
      ${info.problem ? html`<p class="notice warn" role="note">${info.problem}</p>` : nothing}
      ${this.error ? html`<p class="notice err" role="alert">${this.error}</p>` : nothing}
    </div>`;
  }

  render() {
    const info = this.info;
    const again = this.error.includes("Look again") || this.error.includes("Look at Create PR again");
    return html`<nsb-dialog
      heading="Create pull request"
      ?persistent=${this.busy}
      .open=${this.open}
      @close=${(e: Event) => e.target === e.currentTarget && this.close()}
    >
      ${info ? html`<p class="lead">${prLead(info)}</p>` : this.error ? nothing : html`<p class="lead" role="status">Reading the branch…</p>`}
      ${info ? this.renderBody(info) : this.error ? html`<div slot="body"><p class="notice err" role="alert">${this.error}</p></div>` : nothing}
      <nsb-button slot="actions" data-close="cancel" ?disabled=${this.busy}>Cancel</nsb-button>
      ${again ? html`<nsb-button slot="actions" @click=${() => void this.load(true)}>Look again</nsb-button>` : nothing}
      <nsb-button slot="actions" variant="filled" ?loading=${this.busy} ?disabled=${this.blocked()} @click=${() => void this.submit()}>${prButton(info)}</nsb-button>
    </nsb-dialog>`;
  }
}

customElements.define("nsb-pr-dialog", NsbPrDialog);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-pr-dialog": NsbPrDialog;
  }
}
