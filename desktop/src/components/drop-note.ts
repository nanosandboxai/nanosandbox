import { css, html, nothing } from "lit";
import { ARTIFACT, baseName } from "../artifacts";
import { count } from "../bulk";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/icon-button";
import { barIcon } from "./icons";

/** What became of files dropped on a pane. */
export interface Dropped {
  /** How many are on their way (0: settled). */
  busy: number;
  /** Where they are in the guest. */
  paths: string[];
  /** Their paths stand at the prompt. */
  typed: boolean;
  error: string;
}

/** The note's two lines. */
export function dropNoteText(d: Dropped): { title: string; detail: string } {
  if (d.busy > 0) return { title: `Putting ${count(d.busy, ARTIFACT)} into the sandbox`, detail: "" };
  if (d.error) return { title: "Could not put the files into the sandbox", detail: d.error };
  const one = d.paths.length === 1;
  const title = one ? `${baseName(d.paths[0])} is in the sandbox` : `${count(d.paths.length, ARTIFACT)} are in the sandbox`;
  if (d.typed) return { title, detail: `${one ? "Its path is" : "Their paths are"} in the prompt. You press Enter.` };
  return { title, detail: `No terminal took ${one ? "its path, so it was" : "their paths, so they were"} not typed. The panel lists ${one ? "it" : "them"} under Artifacts.` };
}

/** The note lies at the top of the pane's body (`position: relative`). */
export const dropNoteStyles = css`
  .drop-note {
    position: absolute;
    z-index: 3;
    inset: 12px 12px auto;
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 10px 8px 10px 14px;
    border: 1px solid var(--border);
    border-radius: var(--radius-lg);
    background: var(--bg-app);
    color: var(--text);
    font: var(--fs-sm) var(--sans);
  }
  .drop-note > svg {
    flex: none;
    color: var(--text-muted);
  }
  .drop-note > div {
    flex: 1;
    min-width: 0;
    overflow-wrap: anywhere;
  }
  .drop-note small {
    display: block;
    color: var(--text-muted);
    font-size: var(--fs-xs);
  }
  .drop-note.failed small {
    color: var(--err);
  }
`;

export function renderDropNote(d: Dropped, on: { keep: (path: string) => void; close: () => void }) {
  const { title, detail } = dropNoteText(d);
  return html`<div class="drop-note ${d.error ? "failed" : ""}" role="status" aria-busy=${d.busy > 0 ? "true" : "false"}>
    ${barIcon(d.error ? "warn" : "file")}
    <div><b>${title}</b>${detail ? html`<small>${detail}</small>` : nothing}</div>
    ${d.paths.length === 1 ? html`<nsb-button size="sm" variant="ghost" @click=${() => on.keep(d.paths[0])}>Keep in library</nsb-button>` : nothing}
    ${d.busy > 0 ? nothing : html`<nsb-icon-button size="sm" label="Close" @click=${on.close}>${barIcon("x")}</nsb-icon-button>`}
  </div>`;
}
