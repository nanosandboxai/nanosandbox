import { LitElement, css, html, nothing } from "lit";
import { live } from "lit/directives/live.js";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { boxSizing } from "../styles/shared";
import { errorText, notifyError } from "../errors";
import { fileSize } from "../drawer";
import { ARTIFACTS_SOURCE, effectiveArtifacts, noArtifacts, startsWith, tickArtifact, withFiles } from "../artifacts";
import { ARTIFACTS_CHANGED_EVENT } from "../artifacts-sync";
import { artifactsCheck, artifactsList } from "../ipc/artifacts";
import type { ArtifactEntry } from "../ipc/bindings/ArtifactEntry";
import type { ArtifactPicks } from "../ipc/bindings/ArtifactPicks";
import type { ChosenFile } from "../ipc/bindings/ChosenFile";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/checkbox";
import "@nanosandbox/ui/chip";
import "@nanosandbox/ui/icon-button";
import type { NsbCheckbox } from "@nanosandbox/ui/checkbox";
import { listNames } from "../bulk";
import { barIcon, barIconStyles, kitIcon } from "./icons";

/**
 * The New sandbox group **Artifacts**: every library file with a checkbox
 * (ticked: the sandbox starts with it, by who gets the file and what was
 * picked here), and files of this computer only for this sandbox (dashed,
 * with remove). *Upload* adds those.
 *
 * Properties: `picks: ArtifactPicks`, `project` (its path, or null), `note`.
 * Fires `change` with the new {@link ArtifactPicks}, and `problem` with what
 * keeps Create off ("" when nothing does).
 */
export class NsbArtifactPicker extends LitElement {
  static properties = {
    picks: { attribute: false },
    project: { attribute: false },
    note: {},
    entries: { state: true },
    own: { state: true }
  };

  picks: ArtifactPicks = noArtifacts();
  project: string | null = null;
  note = "";
  entries: ArtifactEntry[] = [];
  /** What `picks.files` are, by path. */
  own: Map<string, ChosenFile> = new Map();
  /** The problem last sent. */
  private told = "";

  static styles = [
    boxSizing,
    barIconStyles,
    css`
      :host {
        display: block;
        min-width: 0;
        font-size: var(--fs-sm);
      }
      .gh {
        display: flex;
        align-items: center;
        gap: 8px;
        min-height: 26px;
      }
      .gh h4 {
        margin: 0;
        font-size: var(--fs-sm);
        font-weight: 600;
        color: var(--text-subtle);
      }
      .gh .n {
        margin-left: 6px;
        font-weight: 400;
        color: var(--text-muted);
      }
      .gh nsb-button {
        margin-left: auto;
      }
      .it {
        display: flex;
        align-items: center;
        gap: 8px;
        min-width: 0;
        padding: 6px 0;
        border-top: 1px solid var(--border-subtle);
      }
      .it:first-child {
        border-top: 0;
      }
      .nm {
        min-width: 0;
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
        font: var(--fs-sm) var(--mono);
        color: var(--text);
      }
      .sz {
        flex: none;
        margin-left: auto;
        color: var(--text-muted);
        font-size: var(--fs-xs);
      }
      .own {
        display: grid;
        gap: 6px;
        margin-top: 6px;
      }
      .own .it {
        padding: 4px 6px 4px 12px;
        border: 1px dashed var(--accent);
        border-radius: var(--radius-md);
      }
      .own .it > svg {
        flex: none;
        color: var(--text-muted);
      }
      .bad {
        color: var(--err);
      }
      .note {
        margin: 0;
        padding: 6px 0;
        color: var(--text-muted);
      }
    `
  ];

  connectedCallback(): void {
    super.connectedCallback();
    window.addEventListener(ARTIFACTS_CHANGED_EVENT, this.load);
    void this.load();
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    window.removeEventListener(ARTIFACTS_CHANGED_EVENT, this.load);
  }

  protected willUpdate(changed: Map<PropertyKey, unknown>): void {
    if (changed.has("picks") && this.picks.files.some((f) => !this.own.has(f))) void this.look(this.picks.files);
  }

  private readonly load = async (): Promise<void> => {
    try {
      this.entries = (await artifactsList()).map((r) => r.entry);
    } catch (err) {
      // The group then lists nothing; creation still gives the files in Rust.
      console.warn(`nanosb: could not list the artifacts: ${errorText(err)}`);
    }
  };

  /** Read size and problems of files of this computer. */
  private async look(paths: string[]): Promise<void> {
    try {
      const own = new Map(this.own);
      for (const f of await artifactsCheck(paths)) own.set(f.path, f);
      this.own = own;
    } catch (err) {
      console.warn(`nanosb: could not read the chosen files: ${errorText(err)}`);
    }
  }

  /** Files that can't be used: Create waits until they are left out. */
  get problem(): string {
    const bad = this.picks.files.flatMap((f) => (this.own.get(f)?.problem ? [this.own.get(f)!.name] : []));
    return bad.length === 0 ? "" : `Leave out ${listNames(bad)} under Artifacts: ${bad.length === 1 ? "it" : "they"} can't be put into a sandbox.`;
  }

  protected updated(): void {
    if (this.problem === this.told) return;
    this.told = this.problem;
    this.dispatchEvent(new CustomEvent<string>("problem", { detail: this.told }));
  }

  private emit(picks: ArtifactPicks): void {
    this.picks = picks;
    this.dispatchEvent(new CustomEvent<ArtifactPicks>("change", { detail: picks }));
  }

  private async upload(): Promise<void> {
    try {
      const picked = await openDialog({ multiple: true, directory: false, title: "Files only for this sandbox" });
      if (picked === null) return;
      const paths = Array.isArray(picked) ? picked : [picked];
      await this.look(paths);
      this.emit({ ...this.picks, files: withFiles(this.picks.files, paths) });
    } catch (err) {
      notifyError("Could not choose files", err, { source: ARTIFACTS_SOURCE });
    }
  }

  private renderEntry(e: ArtifactEntry, used: Set<string>) {
    return html`<div class="it" data-id=${e.id}>
      <nsb-checkbox
        label="Use ${e.name}"
        .checked=${live(used.has(e.id))}
        @change=${(ev: Event) => this.emit(tickArtifact(this.picks, e, this.project, (ev.currentTarget as NsbCheckbox).checked))}
      ></nsb-checkbox>
      <span class="nm" title=${e.name}>${e.name}</span>
      ${startsWith(e.given, this.project) ? html`<nsb-chip title=${e.given.to === "all" ? "Given to all sandboxes" : "Given to this project"}>default</nsb-chip>` : nothing}
      <span class="sz">${fileSize(e.size)}</span>
    </div>`;
  }

  private renderOwn(path: string) {
    const f = this.own.get(path);
    if (!f) return nothing;
    return html`<div class="it" data-path=${path}>
      ${kitIcon("file")}
      <span class="nm" title=${path}>${f.name}</span>
      <span class="sz ${f.problem !== null ? "bad" : ""}" role=${f.problem !== null ? "alert" : nothing}>${f.problem ?? `${fileSize(f.size)}, only here`}</span>
      <nsb-icon-button size="sm" label="Leave out ${f.name}" tip="Leave out" @click=${() => this.emit({ ...this.picks, files: this.picks.files.filter((p) => p !== path) })}>${barIcon("x")}</nsb-icon-button>
    </div>`;
  }

  render() {
    const used = effectiveArtifacts(this.entries, this.picks, this.project);
    const any = used.size + this.picks.files.length > 0;
    // The checkboxes fire their own composed change: only ours leaves.
    return html`<section aria-label="Artifacts" @change=${(e: Event) => e.stopPropagation()}>
      <div class="gh">
        <h4>Artifacts ${this.entries.length > 0 ? html`<span class="n">${used.size} of ${this.entries.length}</span>` : nothing}</h4>
        <nsb-button class="upload" size="sm" variant="ghost" @click=${() => void this.upload()}>${barIcon("upload")}Upload</nsb-button>
      </div>
      ${this.entries.length === 0 && this.picks.files.length === 0 ? html`<p class="note">Files the agent starts with. Upload some for this sandbox, or keep them on the Artifacts page for every sandbox.</p>` : nothing}
      <div class="list">${this.entries.map((e) => this.renderEntry(e, used))}</div>
      ${this.picks.files.length > 0 ? html`<div class="own">${this.picks.files.map((p) => this.renderOwn(p))}</div>` : nothing}
      ${this.note && any ? html`<p class="note" role="note">${this.note}</p>` : nothing}
    </section>`;
  }
}

customElements.define("nsb-artifact-picker", NsbArtifactPicker);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-artifact-picker": NsbArtifactPicker;
  }
}
