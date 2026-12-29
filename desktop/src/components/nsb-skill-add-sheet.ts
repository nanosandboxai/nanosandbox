import { LitElement, css, html, nothing } from "lit";
import { live } from "lit/directives/live.js";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { notify } from "../notices";
import { errorText, notifyError } from "../errors";
import { boxSizing } from "../styles/shared";
import { skillCatalogs, skillsAdd, skillsCatalog, skillsImportScan, skillsList } from "../ipc/skills";
import type { CatalogList } from "../ipc/bindings/CatalogList";
import type { CatalogSourceEntry } from "../ipc/bindings/CatalogSourceEntry";
import type { ImportCandidate } from "../ipc/bindings/ImportCandidate";
import type { SkillEntry } from "../ipc/bindings/SkillEntry";
import { IN_THIS_SANDBOX, NAME_SET_BY_YML } from "../skill-picks";
import { SKILLS_SOURCE, addItem, addLabel, addNotice, catalogKey, fileKey, installedKey, offlineNote } from "../skills";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/checkbox";
import "@nanosandbox/ui/chip";
import "@nanosandbox/ui/progress";
import "@nanosandbox/ui/row";
import "@nanosandbox/ui/select";
import "@nanosandbox/ui/sheet";
import "@nanosandbox/ui/tabs";
import "@nanosandbox/ui/text-field";
import type { SelectOption } from "@nanosandbox/ui/select";
import type { CheckedDetail } from "@nanosandbox/ui/switch";
import type { TabItem } from "@nanosandbox/ui/tabs";
import type { ValueDetail } from "@nanosandbox/ui/text-field";

export type AddSheetTab = "installed" | "catalog" | "import";

/**
 * Where the sheet adds to. `"store"` (the Skills page): the skill store.
 * `"sandbox"` (the skill picker): adds to the store if needed, and the
 * picker picks every skill it answers for its sandbox (staged, not
 * applied); a skill the store has can be ticked too (Installed tab, or its
 * catalog row) unless the sandbox has it (`inSandbox`: "In this sandbox"). Both go through the same {@link NsbSkillAddSheet.submit}.
 */
export type AddSheetMode = "store" | "sandbox";

/** `nsb-skills-added` (bubbling, composed): the skills an Add put in the store (in sandbox mode also the stored ones ticked). */
export interface SkillsAddedDetail {
  entries: SkillEntry[];
}

/** One row of a tab. */
interface Row {
  key: string;
  name: string;
  description: string;
  /** Source chip (catalog rows). */
  source?: string;
  /** Why it has no tick: "Installed", or an import's reason. */
  blocked?: string;
  /** The reason is an error (red). */
  error?: boolean;
}

const TAB_LABELS: Record<AddSheetTab, string> = { installed: "Installed", catalog: "Catalog", import: "Import" };

/** A pick from the file / folder dialog (a string, or the first of a list). */
function picked(v: unknown): string | null {
  if (typeof v === "string") return v;
  return Array.isArray(v) && typeof v[0] === "string" ? v[0] : null;
}

/**
 * Add skills (sketch 5j), a kit side sheet: a search box over three tabs —
 * Installed (the store; in `store` mode each row is already there, so it
 * has no tick), Catalog (every enabled source's skills, a source filter,
 * each row with its source chip; a row the store has says Installed and has
 * no tick; offline: "Catalog from <date> — offline" above the cached list)
 * and Import (Choose file / Choose folder; the SKILL.md files found, one
 * that can't be imported shows why and has no tick). Ticks are kept across
 * tabs and searches; the footer button says how many ("Add skill",
 * "Add 3 skills", off at 0). Add makes one `skills_add` call and one
 * notification; the sheet closes only when every skill was added (failed
 * ones stay ticked) and fires `nsb-skills-added`.
 */
export class NsbSkillAddSheet extends LitElement {
  static properties = {
    mode: {},
    inSandbox: { attribute: false },
    nameTaken: { attribute: false },
    open: { state: true },
    tab: { state: true },
    query: { state: true },
    sourceFilter: { state: true },
    checked: { state: true },
    installed: { state: true },
    catalog: { state: true },
    sources: { state: true },
    candidates: { state: true },
    loadError: { state: true },
    scanning: { state: true },
    busy: { state: true }
  };

  mode: AddSheetMode = "store";
  /** Sandbox mode: the ids the sandbox has already (their rows say "In this sandbox", no tick). */
  inSandbox: string[] = [];
  /** Sandbox mode: ids whose name the sandbox's sandbox.yml uses (no tick: Apply would overwrite its own). */
  nameTaken: string[] = [];
  open = false;
  tab: AddSheetTab = "catalog";
  /** The search box (all tabs). */
  query = "";
  /** The Catalog tab's source id ("" all). */
  sourceFilter = "";
  /** Ticked row keys, in the order ticked. */
  checked: string[] = [];
  installed: SkillEntry[] = [];
  catalog: CatalogList | null = null;
  sources: CatalogSourceEntry[] = [];
  candidates: ImportCandidate[] = [];
  /** The catalog could not be read (shown in the Catalog tab). */
  loadError = "";
  scanning = false;
  busy = false;

  static styles = [
    boxSizing,
    css`
      nsb-sheet {
        --sheet-width: min(600px, 92vw);
      }
      .top {
        display: flex;
        flex-direction: column;
        gap: 8px;
        padding: 8px 0 4px;
      }
      .note {
        font-size: var(--fs-sm);
        color: var(--text-muted);
        padding: 8px 0 0;
      }
      .note.offline {
        color: var(--warn);
      }
      .list {
        display: flex;
        flex-direction: column;
      }
      .item {
        display: flex;
        align-items: center;
        gap: 10px;
        padding: 8px 0;
        border-top: 1px solid var(--border-subtle);
      }
      .item:first-child {
        border-top: 0;
      }
      .item .lab {
        flex: 1;
        min-width: 0;
        display: flex;
        flex-direction: column;
        gap: 2px;
      }
      .item .nm {
        font: var(--fs-sm) var(--mono);
        color: var(--text);
      }
      .item .d {
        font-size: var(--fs-xs);
        color: var(--text-muted);
        white-space: nowrap;
        overflow: hidden;
        text-overflow: ellipsis;
      }
      .item .d.err {
        color: var(--err);
        white-space: normal;
      }
      .blank {
        padding: 24px 0;
        text-align: center;
        color: var(--text-muted);
        font-size: var(--fs-sm);
      }
      .loading {
        display: flex;
        justify-content: center;
        padding: 24px 0;
      }
      .notice {
        margin-top: 8px;
      }
    `
  ];

  /** Open on `tab` (default Catalog) with nothing ticked, and read the store, the catalog and its sources. */
  async show(tab: AddSheetTab = "catalog"): Promise<void> {
    this.checked = [];
    this.query = "";
    this.sourceFilter = "";
    this.candidates = [];
    this.tab = tab;
    this.open = true;
    await this.load();
  }

  /** The ticked keys (failed ones stay after an Add). */
  checkedKeys(): string[] {
    return [...this.checked];
  }

  private async load(): Promise<void> {
    const [installed, catalog, sources] = await Promise.allSettled([skillsList(), skillsCatalog(false), skillCatalogs()]);
    if (installed.status === "fulfilled") this.installed = installed.value;
    if (sources.status === "fulfilled") this.sources = sources.value;
    if (catalog.status === "fulfilled") {
      this.catalog = catalog.value;
      this.loadError = "";
    } else {
      this.loadError = errorText(catalog.reason);
    }
  }

  private matchesQuery(name: string, description: string): boolean {
    const q = this.query.trim().toLowerCase();
    return q === "" || name.toLowerCase().includes(q) || description.toLowerCase().includes(q);
  }

  /** Why a stored skill has no tick: in `store` mode it is there already; in `sandbox` mode only when the sandbox has it. */
  private storedBlock(id: string): { blocked?: string } {
    if (this.mode === "store") return { blocked: "Installed" };
    if (this.inSandbox.includes(id)) return { blocked: IN_THIS_SANDBOX };
    return this.nameTaken.includes(id) ? { blocked: NAME_SET_BY_YML } : {};
  }

  private installedRows(): Row[] {
    return this.installed.map((s) => ({ key: installedKey(s.id), name: s.name, description: s.description, ...this.storedBlock(s.id) }));
  }

  private catalogRows(): Row[] {
    const enabled = new Set(this.sources.filter((s) => s.enabled).map((s) => s.id));
    return (this.catalog?.items ?? [])
      .filter((i) => this.sources.length === 0 || enabled.has(i.source_id))
      .filter((i) => this.sourceFilter === "" || i.source_id === this.sourceFilter)
      .map((i) => {
        const row = { name: i.name, description: i.description, source: i.source_name };
        if (i.installed_id === null) return { ...row, key: catalogKey(i) };
        // Stored already: the store row (sandbox mode picks it; its tick is shared with the Installed tab).
        return this.mode === "store" ? { ...row, key: catalogKey(i), blocked: "Installed" } : { ...row, key: installedKey(i.installed_id), ...this.storedBlock(i.installed_id) };
      });
  }

  private importRows(): Row[] {
    return this.candidates.map((c) => ({ key: fileKey(c.path), name: c.name, description: c.path, ...(c.error !== null ? { blocked: c.error, error: true } : {}) }));
  }

  private rows(tab: AddSheetTab): Row[] {
    const all = tab === "installed" ? this.installedRows() : tab === "catalog" ? this.catalogRows() : this.importRows();
    return all.filter((r) => this.matchesQuery(r.name, r.description));
  }

  /** Every row of every tab (unfiltered), by key: the names an Add's notification uses. */
  private rowNames(): Map<string, string> {
    const all = [...this.installedRows(), ...(this.catalog?.items ?? []).map((i) => ({ key: catalogKey(i), name: i.name })), ...this.importRows()];
    return new Map(all.map((r) => [r.key, r.name]));
  }

  /** The tabs' own `change` (a checkbox's or the source filter's bubbles through them too). */
  private tabChanged(e: CustomEvent<ValueDetail>): void {
    if (e.target !== e.currentTarget) return;
    this.tab = e.detail.value as AddSheetTab;
  }

  private toggle(key: string, on: boolean): void {
    this.checked = on ? [...this.checked.filter((k) => k !== key), key] : this.checked.filter((k) => k !== key);
  }

  /** Choose a SKILL.md file or a folder, then list the skills it holds (added to what was listed). */
  async choose(directory: boolean): Promise<void> {
    let path: string | null;
    try {
      path = picked(await openDialog({ multiple: false, directory, title: directory ? "Choose a folder of skills" : "Choose a SKILL.md file" }));
    } catch (err) {
      notifyError("Could not open the file picker", err, { source: SKILLS_SOURCE });
      return;
    }
    if (!path) return;
    this.scanning = true;
    try {
      const found = await skillsImportScan(path);
      const known = new Set(found.map((c) => c.path));
      this.candidates = [...this.candidates.filter((c) => !known.has(c.path)), ...found];
      if (found.length === 0) notify({ tone: "info", title: "No SKILL.md found", detail: path, source: SKILLS_SOURCE });
    } catch (err) {
      notifyError("Could not read the skills", err, { source: SKILLS_SOURCE });
    } finally {
      this.scanning = false;
    }
  }

  /**
   * Add every ticked skill in one call; one notification says how it went.
   * The added ones are unticked; the sheet closes when none failed.
   */
  async submit(): Promise<void> {
    if (this.busy || this.checked.length === 0) return;
    const keys = [...this.checked];
    const names = this.rowNames();
    this.busy = true;
    try {
      const results = await skillsAdd(keys.map(addItem));
      notify(addNotice(results, (key) => names.get(key) ?? key, this.mode === "sandbox" ? "Picked" : "Added"));
      const failed = new Set(results.filter((r) => r.ok === null).map((r) => r.key));
      this.checked = this.checked.filter((k) => failed.has(k));
      const entries = results.flatMap((r) => (r.ok ? [r.ok] : []));
      if (entries.length > 0) this.dispatchEvent(new CustomEvent<SkillsAddedDetail>("nsb-skills-added", { detail: { entries }, bubbles: true, composed: true }));
      if (failed.size === 0) this.open = false;
      else await this.load();
    } catch (err) {
      notifyError("Could not add the skills", err, { source: SKILLS_SOURCE });
    } finally {
      this.busy = false;
    }
  }

  private renderRow(r: Row) {
    const on = this.checked.includes(r.key);
    return html`<div class="item" data-key=${r.key}>
      <nsb-checkbox
        label="Select ${r.name}"
        ?disabled=${r.blocked !== undefined}
        .checked=${live(on && r.blocked === undefined)}
        @change=${(e: CustomEvent<CheckedDetail>) => this.toggle(r.key, e.detail.checked)}
      ></nsb-checkbox>
      <div class="lab">
        <span class="nm">${r.name}</span>
        ${r.error ? html`<span class="d err">${r.blocked}</span>` : html`<span class="d" title=${r.description}>${r.description}</span>`}
      </div>
      ${r.blocked !== undefined && !r.error ? html`<nsb-chip class="installed">${r.blocked}</nsb-chip>` : nothing}
      ${r.source ? html`<nsb-chip class="src">${r.source}</nsb-chip>` : nothing}
    </div>`;
  }

  private renderList(rows: Row[], empty: string) {
    if (rows.length === 0) return html`<div class="blank">${this.query.trim() ? "No skill matches the search." : empty}</div>`;
    return html`<div class="list">${rows.map((r) => this.renderRow(r))}</div>`;
  }

  private renderCatalog() {
    const options: SelectOption[] = [{ value: "", label: "All sources" }, ...this.sources.filter((s) => s.enabled).map((s) => ({ value: s.id, label: s.name }))];
    return html`<nsb-row label="Source">
        <nsb-select .options=${options} .value=${live(this.sourceFilter)} @change=${(e: CustomEvent<ValueDetail>) => (this.sourceFilter = e.detail.value)}></nsb-select>
      </nsb-row>
      ${this.loadError ? html`<div class="notice" role="alert">Could not read the catalog: ${this.loadError}</div>` : nothing}
      ${this.catalog?.offline ? html`<div class="note offline" role="status">${offlineNote(this.catalog.fetched_ms)}</div>` : nothing}
      ${this.catalog === null && !this.loadError
        ? html`<div class="loading"><nsb-progress circular size="16" label="Loading the catalog"></nsb-progress></div>`
        : this.renderList(this.rows("catalog"), "No catalog skills. Switch a catalog on in Catalogs.")}`;
  }

  private renderImport() {
    if (this.scanning) return html`<div class="loading"><nsb-progress circular size="16" label="Reading the skills"></nsb-progress></div>`;
    return this.renderList(this.rows("import"), "Choose a SKILL.md, or a folder with one skill per sub-folder. Only SKILL.md is imported.");
  }

  /** The Import tab's buttons, on the tabs' line. */
  private renderImportActions() {
    return html`<nsb-button slot="actions" size="sm" class="choose-file" ?disabled=${this.scanning} @click=${() => void this.choose(false)}>Choose file</nsb-button>
      <nsb-button slot="actions" size="sm" class="choose-folder" ?disabled=${this.scanning} @click=${() => void this.choose(true)}>Choose folder</nsb-button>`;
  }

  private renderTab() {
    if (this.tab === "installed") return this.renderList(this.rows("installed"), "No skills in the store yet.");
    if (this.tab === "catalog") return this.renderCatalog();
    return this.renderImport();
  }

  render() {
    const n = this.checked.length;
    const tabs: TabItem[] = (["installed", "catalog", "import"] as const).map((t) => ({ value: t, label: TAB_LABELS[t], count: this.rows(t).length }));
    return html`<nsb-sheet heading="Add skills" sub=${this.mode === "sandbox" ? "Pick skills for this sandbox; new ones are added to the store" : "Add skills to the store; choose them per sandbox later"} .open=${this.open} ?persistent=${this.busy} @close=${() => (this.open = false)}>
      ${this.open
        ? html`<div class="top">
              <!-- free text: a search matches any typed text -->
              <nsb-text-field
                class="search"
                type="search"
                label="Search skills"
                placeholder="Search skills…"
                .value=${live(this.query)}
                @input=${(e: CustomEvent<ValueDetail>) => (this.query = e.detail.value)}
              ></nsb-text-field>
              <nsb-tabs label="Add skills from" .tabs=${tabs} .value=${this.tab} @change=${(e: CustomEvent<ValueDetail>) => this.tabChanged(e)}>
                ${this.tab === "import" ? this.renderImportActions() : nothing}
                <div slot=${this.tab}>${this.renderTab()}</div>
              </nsb-tabs>
            </div>`
        : nothing}
      <nsb-button slot="footer" data-close="cancel" ?disabled=${this.busy}>Cancel</nsb-button>
      <nsb-button slot="footer" class="add" variant="filled" ?loading=${this.busy} ?disabled=${n === 0 || this.busy} @click=${() => void this.submit()}>${addLabel(n)}</nsb-button>
    </nsb-sheet>`;
  }
}

customElements.define("nsb-skill-add-sheet", NsbSkillAddSheet);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-skill-add-sheet": NsbSkillAddSheet;
  }
}
