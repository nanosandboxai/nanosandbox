import { LitElement, css, html, nothing } from "lit";
import { errorText } from "../errors";
import { live } from "lit/directives/live.js";
import "@nanosandbox/ui/checkbox";
import type { CheckedDetail } from "@nanosandbox/ui/switch";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import type { UnlistenFn } from "@tauri-apps/api/event";
import { boxSizing } from "../styles/shared";
import { importApply, importPreview, inTauri } from "../ipc/client";
import type { ImportEntry } from "../ipc/bindings/ImportEntry";
import type { ImportEvent } from "../ipc/bindings/ImportEvent";
import type { ImportPreview } from "../ipc/bindings/ImportPreview";
import type { ImportResult } from "../ipc/bindings/ImportResult";
import { actionLabel, applyCommand, entryExtras, entryMode, entryResources, entryTitle, isManifestPath, isSelected, outcomeLabel, resultSummary, skillsNotice } from "../import";
import { notify, type NotifyOptions } from "../notices";
import { barIcon, barIconStyles } from "./icons";

/** Ask for a sandbox.yml (null when cancelled). */
export async function pickManifest(): Promise<string | null> {
  const picked = await openDialog({
    multiple: false,
    directory: false,
    title: "Import sandbox.yml",
    filters: [{ name: "sandbox.yml", extensions: ["yml", "yaml"] }]
  });
  return typeof picked === "string" ? picked : null;
}

/** Call `cb` with the first .yml/.yaml file dropped on the window (Tauri drag-drop). */
export async function onManifestDrop(cb: (path: string) => void): Promise<UnlistenFn> {
  if (!inTauri()) return () => {};
  return getCurrentWebview().onDragDropEvent((e) => {
    if (e.payload.type !== "drop") return;
    const path = e.payload.paths.find(isManifestPath);
    if (path) cb(path);
  });
}

/** Where the sheet is: reviewing the preview, applying, or showing results. */
export type ImportPhase = "preview" | "applying" | "done";

/**
 * The Import sandbox.yml sheet (New sandbox's sheet style, sketch screen 3):
 * every entry of the manifest at `path` with its agent, model, project,
 * resources, MCP/skills counts, env key NAMES (never values), validation
 * error and what Apply does (create / recreate / start / skip), plus
 * `--force` and the equivalent `nanosb apply` line. Apply deploys the
 * selected entries like `nanosb apply` and shows a result row per entry.
 * Fires `nsb-close`.
 */
export class NsbImportSheet extends LitElement {
  static properties = {
    path: {},
    preview: { state: true },
    force: { state: true },
    selected: { state: true },
    phase: { state: true },
    applying: { state: true },
    results: { state: true },
    error: { state: true }
  };

  /** The manifest (or a directory holding one). */
  path = "";
  preview: ImportPreview | null = null;
  /** `--force`: recreate even when unchanged. Off by default. */
  force = false;
  /** Entry names to apply (see `isSelected`: valid ones, never a recreate unless ticked). */
  selected: string[] = [];
  /** The user's explicit ticks, kept across preview reloads (e.g. `--force`). */
  private choice: Record<string, boolean> = {};
  phase: ImportPhase = "preview";
  /** The entry being applied now. */
  applying: string | null = null;
  results: Record<string, ImportResult> = {};
  error: string | null = null;
  private missingSkills: NotifyOptions | null = null;

  private seq = 0;
  private readonly onKey = (e: KeyboardEvent) => {
    if (e.key === "Escape" && this.phase !== "applying") {
      e.preventDefault();
      e.stopPropagation();
      this.close();
    }
  };

  static styles = css`
    ${boxSizing}
    ${barIconStyles}
    :host {
      display: block;
      width: 720px;
      max-width: calc(100vw - 32px);
      background: var(--bg-surface);
      border: 1px solid var(--border);
      border-radius: 12px;
      box-shadow: 0 24px 60px rgba(0, 0, 0, 0.6);
      overflow: hidden;
      color: var(--text);
      font: 13px/1.45 var(--sans);
    }
    header {
      padding: 16px 18px 6px;
      display: flex;
      align-items: center;
    }
    h3 {
      margin: 0;
      font-size: 15px;
      font-weight: 600;
    }
    .kbd {
      font: 11px var(--mono);
      padding: 0 5px;
      border: 1px solid var(--border);
      border-radius: 4px;
      color: var(--text-muted);
      margin-left: auto;
    }
    .file {
      padding: 0 18px 12px;
      font-size: 12px;
      color: var(--text-muted);
      overflow-wrap: anywhere;
    }
    .file code {
      font: 11.5px var(--mono);
      color: var(--text-subtle);
    }
    .list {
      max-height: min(52vh, 460px);
      overflow: auto;
      margin: 0 18px;
      border: 1px solid var(--border);
      border-radius: 8px;
      background: var(--bg-elevated);
    }
    .entry {
      display: grid;
      grid-template-columns: 22px 1fr auto;
      gap: 2px 8px;
      padding: 9px 12px;
      border-top: 1px solid var(--border-subtle);
      font-size: 12px;
    }
    .entry:first-child {
      border-top: 0;
    }
    .entry nsb-checkbox {
      align-self: start;
      margin-top: 1px;
    }
    .entry b {
      font-size: 13px;
      font-weight: 600;
    }
    .entry .meta,
    .entry .keys,
    .entry .err,
    .entry .warn {
      grid-column: 2 / 4;
    }
    .warn {
      color: var(--warn);
      white-space: pre-wrap;
    }
    .meta {
      color: var(--text-muted);
      display: flex;
      flex-wrap: wrap;
      gap: 2px 12px;
    }
    .mono {
      font-family: var(--mono);
      font-size: 11.5px;
    }
    .keys {
      display: flex;
      flex-wrap: wrap;
      gap: 4px;
      align-items: center;
      color: var(--text-muted);
    }
    .chip {
      display: inline-flex;
      align-items: center;
      gap: 4px;
      font: 10.5px var(--mono);
      padding: 0 6px;
      border-radius: 4px;
      border: 1px solid var(--border);
      color: var(--text-subtle);
      line-height: 1.45;
      white-space: nowrap;
    }
    .side {
      display: flex;
      gap: 6px;
      align-items: center;
      justify-content: flex-end;
    }
    .chip.create,
    .chip.created {
      color: var(--ok);
      border-color: currentColor;
    }
    .chip.recreate,
    .chip.recreated,
    .chip.start,
    .chip.started {
      color: var(--warn);
      border-color: currentColor;
    }
    .chip.failed {
      color: var(--err);
      border-color: currentColor;
    }
    .err {
      color: var(--err);
      white-space: pre-wrap;
    }
    .entry.invalid b {
      color: var(--text-muted);
    }
    .opts {
      display: flex;
      padding: 12px 18px 10px;
    }
    .opts .muted {
      color: var(--text-muted);
    }
    .cmdline {
      margin: 0 18px;
      padding: 8px 10px;
      border: 1px dashed var(--border);
      border-radius: 6px;
      font: 11.5px/1.45 var(--mono);
      color: var(--text-muted);
      overflow-wrap: anywhere;
    }
    .cmdline.note {
      font-family: var(--sans);
    }
    .error {
      margin: 10px 18px 0;
      color: var(--err);
      font-size: 12px;
      white-space: pre-wrap;
    }
    .empty {
      padding: 16px 12px;
      color: var(--text-muted);
    }
    footer {
      display: flex;
      gap: 8px;
      align-items: center;
      justify-content: flex-end;
      padding: 14px 18px;
      border-top: 1px solid var(--border-subtle);
      margin-top: 14px;
    }
    footer .summary {
      margin-right: auto;
      color: var(--text-muted);
      font-size: 12px;
    }
    .btn {
      display: inline-flex;
      align-items: center;
      gap: 6px;
      border: 1px solid var(--border);
      background: var(--bg-elevated);
      color: var(--text);
      border-radius: 6px;
      padding: 5px 10px;
      font: 500 12px var(--sans);
      white-space: nowrap;
      cursor: pointer;
    }
    .btn.primary {
      background: var(--accent);
      border-color: var(--accent);
      color: #1a0a0c;
    }
    .btn:disabled {
      opacity: 0.6;
      cursor: default;
    }
  `;

  connectedCallback(): void {
    super.connectedCallback();
    window.addEventListener("keydown", this.onKey, true);
    void this.load();
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    this.flushNotice();
    window.removeEventListener("keydown", this.onKey, true);
  }

  protected willUpdate(changed: Map<PropertyKey, unknown>): void {
    if (changed.has("path") && changed.get("path") !== undefined && this.isConnected) void this.load();
  }

  /** (Re)load the preview; keeps the selection where the entry still exists. */
  async load(): Promise<void> {
    const seq = ++this.seq;
    try {
      const p = await importPreview(this.path, this.force);
      if (seq !== this.seq) return;
      this.selected = p.entries.filter((e) => isSelected(e, this.choice)).map((e) => e.name);
      this.preview = p;
      this.error = null;
    } catch (err) {
      if (seq === this.seq) this.error = errorText(err);
    }
  }

  /** The skills the import did not add, notified once the sheet closes. */
  private flushNotice(): void {
    const missing = this.missingSkills;
    this.missingSkills = null;
    if (missing) notify(missing);
  }

  private close(): void {
    this.flushNotice();
    this.dispatchEvent(new CustomEvent("nsb-close", { bubbles: true, composed: true }));
  }

  private toggle(name: string, on: boolean): void {
    this.choice = { ...this.choice, [name]: on };
    this.selected = on ? [...this.selected, name] : this.selected.filter((n) => n !== name);
  }

  private setForce(on: boolean): void {
    this.force = on;
    void this.load();
  }

  private onEvent(ev: ImportEvent): void {
    if (ev.kind === "Applying") this.applying = ev.name;
    else this.results = { ...this.results, [ev.result.name]: ev.result };
  }

  /** Apply the selected entries; result rows replace the action chips. */
  async apply(): Promise<void> {
    const p = this.preview;
    if (!p || !p.can_apply || this.selected.length === 0) return;
    this.phase = "applying";
    this.results = {};
    this.error = null;
    try {
      const rows = await importApply(p.file, this.force, [...this.selected], (ev) => this.onEvent(ev));
      this.results = Object.fromEntries(rows.map((r) => [r.name, r]));
      // The rows name them now; the one notification comes when the sheet
      // closes, so it never sits over the sheet's Done button.
      this.missingSkills = skillsNotice(rows);
    } catch (err) {
      this.error = errorText(err);
    } finally {
      this.applying = null;
      this.phase = Object.keys(this.results).length > 0 ? "done" : "preview";
    }
  }

  private renderSide(e: ImportEntry) {
    const result = this.results[e.name];
    if (result) {
      return html`<span class="chip ${result.outcome}" title=${result.detail}>${result.outcome === "failed" ? html`${barIcon("x", "i sm")}failed` : html`${barIcon("check", "i sm")}${outcomeLabel(result.outcome)}`}</span>`;
    }
    if (this.applying === e.name) return html`<span class="chip">applying…</span>`;
    return html`${e.existing ? html`<span class="chip">${e.existing}</span>` : nothing}${e.action
        ? html`<span class="chip ${e.action}">${actionLabel(e.action, e.existing)}</span>`
        : nothing}`;
  }

  private renderEntry(e: ImportEntry) {
    const invalid = e.error !== null;
    const result = this.results[e.name];
    const meta = [entryMode(e), e.project, entryResources(e), entryExtras(e)].filter((m): m is string => m !== null);
    return html`<div class="entry ${invalid ? "invalid" : ""}">
      <nsb-checkbox
        label="Apply ${e.name}"
        .checked=${live(this.selected.includes(e.name))}
        ?disabled=${invalid || this.phase !== "preview"}
        @change=${(ev: CustomEvent<CheckedDetail>) => this.toggle(e.name, ev.detail.checked)}
      ></nsb-checkbox>
      <div><b>${e.name}</b> <span class="mono">${entryTitle(e)}</span></div>
      <div class="side">${this.renderSide(e)}</div>
      ${meta.length > 0 ? html`<div class="meta">${meta.map((m) => html`<span>${m}</span>`)}</div>` : nothing}
      ${e.env_keys.length > 0 || e.mounts.length > 0
        ? html`<div class="keys">
            ${e.env_keys.length > 0 ? html`env ${e.env_keys.map((k) => html`<span class="chip">${k}</span>`)}` : nothing}
            ${e.mounts.map((m) => html`<span class="chip">${m}</span>`)}
          </div>`
        : nothing}
      ${e.notice !== null && e.action !== "unchanged" ? html`<div class="warn">${e.notice}</div>` : nothing}
      ${invalid ? html`<div class="err">${e.error}</div>` : nothing}
      ${result?.outcome === "failed" ? html`<div class="err">${result.detail}</div>` : nothing}
      ${result && result.skill_problems.length > 0
        ? html`<div class="warn">Skills not added: ${result.skill_problems.join(" · ")}</div>`
        : nothing}
    </div>`;
  }

  private renderCommand(p: ImportPreview) {
    const all = p.entries.map((e) => e.name);
    if (this.selected.length === 0) return html`<div class="cmdline note" role="note">Select a sandbox to apply.</div>`;
    const line = applyCommand(p.file, this.force, this.selected, all);
    return line
      ? html`<div class="cmdline">$ ${line}</div>`
      : html`<div class="cmdline note" role="note">No single nanosb apply line: --sandbox takes one name.</div>`;
  }

  private renderFooter(p: ImportPreview | null) {
    if (this.phase === "done") {
      return html`<footer>
        <span class="summary">${resultSummary(Object.values(this.results))}</span>
        <button class="btn primary" @click=${() => this.close()}>Done</button>
      </footer>`;
    }
    const n = this.selected.length;
    const blocked = p !== null && !p.can_apply;
    return html`<footer>
      ${blocked ? html`<span class="summary">Fix the errors above: nanosb apply refuses the whole file.</span>` : nothing}
      <button class="btn" ?disabled=${this.phase === "applying"} @click=${() => this.close()}>Cancel</button>
      <button class="btn primary" ?disabled=${!p || blocked || n === 0 || this.phase !== "preview"} @click=${() => void this.apply()}>
        ${this.phase === "applying" ? "Applying…" : `Apply ${n} sandbox${n === 1 ? "" : "es"}`}
      </button>
    </footer>`;
  }

  render() {
    const p = this.preview;
    return html`<div role="dialog" aria-modal="true" aria-labelledby="import-title">
      <header><h3 id="import-title">Import sandbox.yml</h3><span class="kbd">esc</span></header>
      <div class="file">
        <code>${p?.file ?? this.path}</code>${p && p.error === null
          ? html` · ${p.entries.length} sandbox${p.entries.length === 1 ? "" : "es"} · relative paths resolve against <code>${p.dir}</code>`
          : nothing}
      </div>
      ${p?.error ? html`<div class="error" role="alert">${p.error}</div>` : nothing}
      ${p && p.error === null
        ? html`<div class="list">
            ${p.entries.length === 0 ? html`<div class="empty">The file defines no sandboxes.</div>` : p.entries.map((e) => this.renderEntry(e))}
          </div>`
        : nothing}
      ${p && p.error === null
        ? html`<div class="opts">
              <nsb-checkbox .checked=${live(this.force)} ?disabled=${this.phase !== "preview"} @change=${(ev: CustomEvent<CheckedDetail>) => this.setForce(ev.detail.checked)}
                >Recreate unchanged sandboxes too <span class="muted">(--force)</span></nsb-checkbox
              >
            </div>
            ${this.renderCommand(p)}`
        : nothing}
      ${this.error ? html`<div class="error" role="alert">${this.error}</div>` : nothing}
      ${this.renderFooter(p)}
    </div>`;
  }
}

customElements.define("nsb-import-sheet", NsbImportSheet);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-import-sheet": NsbImportSheet;
  }
}
