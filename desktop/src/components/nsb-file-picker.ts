import { LitElement, css, html, nothing } from "lit";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { boxSizing } from "../styles/shared";
import { errorText } from "../errors";
import { fileSize } from "../drawer";
import { baseName } from "../artifacts";
import { FileDrop } from "../file-drop";
import { artifactsCheck } from "../ipc/artifacts";
import type { ChosenFile } from "../ipc/bindings/ChosenFile";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/icon-button";
import { barIcon, barIconStyles, kitIcon } from "./icons";

/** `change` (not composed): the files as they are now. */
export type FilesDetail = ChosenFile[];

/**
 * The place for files in a form: a dashed area that takes dropped files or
 * opens the system's file dialog, and under it a row for each file with its
 * size, what the form says about it (`about`) and remove. A file that can't
 * be used (a folder, too large) says why in its row.
 *
 * Properties: `files: ChosenFile[]`, `multiple` (else another file takes the
 * first one's place), `busy`, `about: (f) => string`, `hint`.
 */
export class NsbFilePicker extends LitElement {
  static properties = {
    files: { attribute: false },
    multiple: { type: Boolean },
    busy: { type: Boolean },
    hint: {},
    about: { attribute: false },
    error: { state: true }
  };

  files: ChosenFile[] = [];
  multiple = false;
  busy = false;
  hint = "";
  about: (f: ChosenFile) => string = () => "";
  error = "";

  private readonly drop = new FileDrop(this, {
    target: () => (this.busy ? null : this.renderRoot.querySelector(".area")),
    onFiles: (paths) => void this.add(paths)
  });

  static styles = [
    boxSizing,
    barIconStyles,
    css`
      :host {
        display: grid;
        gap: 8px;
        min-width: 0;
      }
      .area {
        display: flex;
        flex-wrap: wrap;
        align-items: center;
        justify-content: center;
        gap: 8px 12px;
        min-height: 84px;
        padding: 16px;
        border: 1.5px dashed var(--border-strong);
        border-radius: var(--radius-lg);
        background: var(--bg);
        color: var(--text-muted);
        font-size: var(--fs-sm);
        transition:
          border-color var(--motion-fast) var(--ease-standard),
          background var(--motion-fast) var(--ease-standard);
      }
      .area > svg {
        width: 20px;
        height: 20px;
        color: var(--accent-ink);
      }
      .area.over {
        border-color: var(--accent);
        background: var(--wash);
        color: var(--text);
      }
      .hint {
        margin: 0;
        color: var(--text-muted);
        font-size: var(--fs-xs);
      }
      .err {
        margin: 0;
        color: var(--err);
        font-size: var(--fs-sm);
      }
      ul {
        display: grid;
        grid-template-columns: minmax(0, 1fr);
        gap: 6px;
        max-height: 38vh;
        overflow-y: auto;
        scrollbar-width: thin;
        margin: 0;
        padding: 0;
        list-style: none;
      }
      li {
        display: flex;
        align-items: center;
        gap: 10px;
        min-height: 48px;
        padding: 6px 8px 6px 14px;
        border: 1px solid var(--border);
        border-radius: var(--radius-md);
        font-size: var(--fs-sm);
      }
      li > svg {
        flex: none;
        color: var(--text-muted);
      }
      li > div {
        flex: 1;
        min-width: 0;
      }
      li b {
        display: block;
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
        font: 500 var(--fs-sm) var(--mono);
      }
      li small {
        display: block;
        color: var(--text-muted);
        font-size: var(--fs-xs);
      }
      li .bad {
        color: var(--err);
      }
    `
  ];

  private set(files: ChosenFile[]): void {
    this.files = files;
    this.dispatchEvent(new CustomEvent<FilesDetail>("change", { detail: files }));
  }

  /** Look at files of this computer and list them; a newer one of the same name takes the older one's place. */
  async add(paths: string[]): Promise<void> {
    this.error = "";
    if (paths.length === 0) return;
    if (!this.multiple && paths.length > 1) {
      this.error = "Choose one file only";
      return;
    }
    try {
      const more = [...new Map((await artifactsCheck(paths)).map((f) => [f.name, f])).values()];
      this.set(this.multiple ? [...this.files.filter((f) => !more.some((m) => m.name === f.name)), ...more] : more);
    } catch (err) {
      this.error = errorText(err);
    }
  }

  private async choose(): Promise<void> {
    try {
      const picked = await openDialog({ multiple: this.multiple, directory: false, title: this.multiple ? "Choose files" : "Choose a file" });
      if (picked !== null) await this.add(Array.isArray(picked) ? picked : [picked]);
    } catch (err) {
      this.error = errorText(err);
    }
  }

  private async leaveOut(f: ChosenFile): Promise<void> {
    this.set(this.files.filter((o) => o !== f));
    await this.updateComplete;
    this.renderRoot.querySelector<HTMLElement>(".area nsb-button")?.focus();
  }

  render() {
    const it = this.multiple ? "them" : "it";
    const label = this.multiple ? "Choose files" : this.files.length > 0 ? "Choose another file" : "Choose a file";
    return html`<div class="area ${this.drop.over ? "over" : ""}">
        ${barIcon("upload")}
        <nsb-button size="sm" variant="outline" ?disabled=${this.busy} @click=${() => void this.choose()}>${label}</nsb-button>
        <span>${this.drop.over ? `Drop ${it} here` : `or drop ${it} here`}</span>
      </div>
      ${this.hint ? html`<p class="hint">${this.hint}</p>` : nothing}
      ${this.error ? html`<p class="err" role="alert">${this.error}</p>` : nothing}
      ${this.files.length === 0
        ? nothing
        : html`<ul aria-label="Chosen files">
            ${this.files.map((f) => {
              const about = this.about(f);
              return html`<li>
                ${kitIcon("file")}
                <div>
                  <b title=${f.path}>${f.name || baseName(f.path)}</b>
                  ${f.problem !== null ? html`<small class="bad" role="alert">${f.problem}</small>` : html`<small>${fileSize(f.size)}${about ? `, ${about}` : ""}</small>`}
                </div>
                ${this.busy ? nothing : html`<nsb-icon-button size="sm" label="Remove ${f.name}" tip="Remove" @click=${() => void this.leaveOut(f)}>${barIcon("x")}</nsb-icon-button>`}
              </li>`;
            })}
          </ul>`}`;
  }
}

customElements.define("nsb-file-picker", NsbFilePicker);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-file-picker": NsbFilePicker;
  }
}
