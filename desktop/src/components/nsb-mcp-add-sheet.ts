import { LitElement, css, html, nothing } from "lit";
import { live } from "lit/directives/live.js";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { notify } from "../notices";
import { errorText, notifyError } from "../errors";
import { boxSizing } from "../styles/shared";
import { mcpAdd, mcpCatalog, mcpImportLocations, mcpImportScan, mcpList } from "../ipc/mcp";
import type { CatalogMcp } from "../ipc/bindings/CatalogMcp";
import type { CatalogOption } from "../ipc/bindings/CatalogOption";
import type { McpAddItem } from "../ipc/bindings/McpAddItem";
import type { McpCatalogList } from "../ipc/bindings/McpCatalogList";
import type { McpEntry } from "../ipc/bindings/McpEntry";
import type { McpImportCandidate } from "../ipc/bindings/McpImportCandidate";
import type { McpImportLocation } from "../ipc/bindings/McpImportLocation";
import { MCP_SOURCE, transportLabel, transportSummary } from "../mcp";
import { addLabel, addNotice, catalogKey, importKey, installedId, installedKey, type AddFailure } from "../mcp-page";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/checkbox";
import "@nanosandbox/ui/chip";
import "@nanosandbox/ui/progress";
import "@nanosandbox/ui/select";
import "@nanosandbox/ui/sheet";
import "@nanosandbox/ui/tabs";
import "@nanosandbox/ui/text-field";
import type { SelectOption } from "@nanosandbox/ui/select";
import type { CheckedDetail } from "@nanosandbox/ui/switch";
import type { TabItem } from "@nanosandbox/ui/tabs";
import type { ValueDetail } from "@nanosandbox/ui/text-field";
import "./nsb-mcp-dialog";
import { IN_THIS_SANDBOX, NAME_SET_BY_YML } from "../skill-picks";
import type { McpSavedDetail, NsbMcpDialog } from "./nsb-mcp-dialog";

export type McpAddTab = "installed" | "catalog" | "import";

/**
 * Where the sheet adds to. `"store"` (the MCP servers page): the store.
 * `"sandbox"` (a sandbox's MCP picker): adds to the store if needed, and the
 * picker picks every server it answers; a stored server can be ticked too
 * (Installed tab, or its catalog row) unless the sandbox has it
 * (`inSandbox`: "In this sandbox").
 */
export type McpAddMode = "store" | "sandbox";

/** `nsb-mcp-added` (bubbling, composed): the servers an Add put in the store (in sandbox mode also the stored ones ticked). */
export interface McpAddedDetail {
  entries: McpEntry[];
}

/** How long the Catalog search waits after the last key before it asks the catalogs. */
export const SEARCH_DEBOUNCE_MS = 250;

/** One row of a tab. */
interface Row {
  key: string;
  name: string;
  /** A second line: the registry name or the file. */
  sub?: string;
  description: string;
  /** Chips: the source, the transport. */
  chips: string[];
  /** Why it has no tick: "Installed", or an import's reason. */
  blocked?: string;
  error?: boolean;
  /** Catalog rows: the item (its options). */
  item?: CatalogMcp;
}

const TAB_LABELS: Record<McpAddTab, string> = { installed: "Installed", catalog: "Catalog", import: "Import" };

function picked(v: unknown): string | null {
  if (typeof v === "string") return v;
  return Array.isArray(v) && typeof v[0] === "string" ? v[0] : null;
}

/**
 * Add MCP servers (sketch 5n), a kit side sheet: a search box over three
 * tabs — Installed (the store; in `store` mode each row is already there,
 * so it has no tick), Catalog (the catalogs' servers; typing searches them
 * through `mcp_catalog`, debounced; each row has its title, registry name,
 * description, catalog chip and the way it runs — the first option, or a
 * small select when there are several; an option that needs input (an API
 * key) opens the New MCP server dialog filled in with it instead of a tick,
 * and that dialog adds it) and Import (buttons for the other tools' configs
 * found on this computer, plus Choose file; the servers listed, one that
 * can't be added shows why and has no tick). Ticks are kept across tabs;
 * the footer says how many ("Add server", "Add 3 servers"). Add makes one
 * `mcp_add` call and one notification; the sheet closes only when every
 * server was added (failed ones stay ticked) and fires `nsb-mcp-added`.
 */
export class NsbMcpAddSheet extends LitElement {
  static properties = {
    mode: {},
    inSandbox: { attribute: false },
    nameTaken: { attribute: false },
    open: { state: true },
    tab: { state: true },
    query: { state: true },
    checked: { state: true },
    choice: { state: true },
    installed: { state: true },
    catalog: { state: true },
    searching: { state: true },
    candidates: { state: true },
    locations: { state: true },
    loadError: { state: true },
    scanning: { state: true },
    busy: { state: true }
  };

  mode: McpAddMode = "store";
  /** Sandbox mode: the ids the sandbox has already (their rows say "In this sandbox", no tick). */
  inSandbox: string[] = [];
  /** Sandbox mode: ids whose name the sandbox's sandbox.yml uses (no tick: Apply would overwrite its own). */
  nameTaken: string[] = [];
  open = false;
  tab: McpAddTab = "catalog";
  query = "";
  /** Ticked row keys, in the order ticked. */
  checked: string[] = [];
  /** The option index picked per catalog key (0 when absent). */
  choice: Record<string, number> = {};
  installed: McpEntry[] = [];
  catalog: McpCatalogList | null = null;
  /** A catalog search is under way. */
  searching = false;
  candidates: McpImportCandidate[] = [];
  locations: McpImportLocation[] = [];
  loadError = "";
  scanning = false;
  busy = false;
  /** Every catalog item seen (any search), by key: an Add needs its options after the search changed. */
  private seen = new Map<string, CatalogMcp>();
  private timer: ReturnType<typeof setTimeout> | null = null;
  /** The catalog query last asked (a late answer to an older one is dropped). */
  private asked = "";

  static styles = [
    boxSizing,
    css`
      nsb-sheet {
        --sheet-width: min(640px, 92vw);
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
        font-size: var(--fs-sm);
        color: var(--text);
      }
      .item .sub {
        font: var(--fs-xs) var(--mono);
        color: var(--text-muted);
        white-space: nowrap;
        overflow: hidden;
        text-overflow: ellipsis;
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
      .item .opt {
        padding-top: 4px;
      }
      .chips {
        display: flex;
        gap: 4px;
        flex-shrink: 0;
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

  disconnectedCallback(): void {
    super.disconnectedCallback();
    if (this.timer !== null) clearTimeout(this.timer);
  }

  /** Open on `tab` (default Catalog) with nothing ticked, and read the store, the catalog and the import locations. */
  async show(tab: McpAddTab = "catalog"): Promise<void> {
    this.checked = [];
    this.choice = {};
    this.query = "";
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
    const [installed, , locations] = await Promise.allSettled([mcpList(), this.search(this.query.trim()), mcpImportLocations()]);
    if (installed.status === "fulfilled") this.installed = installed.value;
    if (locations.status === "fulfilled") this.locations = locations.value;
  }

  /** Ask the catalogs for `query` ("" the cached first pages). */
  private async search(query: string): Promise<void> {
    this.asked = query;
    this.searching = true;
    try {
      const list = await mcpCatalog(query, false);
      if (this.asked !== query) return;
      for (const i of list.items) this.seen.set(catalogKey(i), i);
      this.catalog = list;
      this.loadError = "";
    } catch (err) {
      if (this.asked === query) this.loadError = errorText(err);
    } finally {
      if (this.asked === query) this.searching = false;
    }
  }

  private typed(value: string): void {
    this.query = value;
    if (this.timer !== null) clearTimeout(this.timer);
    this.timer = setTimeout(() => {
      this.timer = null;
      void this.search(value.trim());
    }, SEARCH_DEBOUNCE_MS);
  }

  private matchesQuery(...texts: string[]): boolean {
    const q = this.query.trim().toLowerCase();
    return q === "" || texts.some((t) => t.toLowerCase().includes(q));
  }

  /** Why a stored server has no tick: in `store` mode it is there already; in `sandbox` mode only when the sandbox has it. */
  private storedBlock(id: string): { blocked?: string } {
    if (this.mode === "store") return { blocked: "Installed" };
    if (this.inSandbox.includes(id)) return { blocked: IN_THIS_SANDBOX };
    return this.nameTaken.includes(id) ? { blocked: NAME_SET_BY_YML } : {};
  }

  private installedRows(): Row[] {
    return this.installed.map((s) => ({
      key: installedKey(s.id),
      name: s.name,
      description: s.description || transportSummary(s.transport),
      chips: [transportLabel(s.transport)],
      ...this.storedBlock(s.id)
    }));
  }

  private option(item: CatalogMcp): CatalogOption | undefined {
    return item.options[this.choice[catalogKey(item)] ?? 0];
  }

  private catalogRows(): Row[] {
    return (this.catalog?.items ?? []).map((i) => {
      const row = { name: i.title || i.server, sub: i.server, description: i.description, chips: [i.source_name], item: i };
      if (i.installed_id !== null) {
        return this.mode === "store" ? { ...row, key: catalogKey(i), blocked: "Installed" } : { ...row, key: installedKey(i.installed_id), ...this.storedBlock(i.installed_id) };
      }
      if (i.options.length === 0) return { ...row, key: catalogKey(i), blocked: "No way to run it is listed", error: true };
      return { ...row, key: catalogKey(i) };
    });
  }

  private importRows(): Row[] {
    return this.candidates.map((c) => ({
      key: importKey(c),
      name: c.input.name,
      sub: c.from,
      description: c.input.description || transportSummary(c.input.transport),
      chips: [transportLabel(c.input.transport)],
      ...(c.error !== null ? { blocked: c.error, error: true } : {})
    }));
  }

  private rows(tab: McpAddTab): Row[] {
    if (tab === "catalog") return this.catalogRows();
    const all = tab === "installed" ? this.installedRows() : this.importRows();
    return all.filter((r) => this.matchesQuery(r.name, r.description));
  }

  private tabChanged(e: CustomEvent<ValueDetail>): void {
    if (e.target !== e.currentTarget) return;
    this.tab = e.detail.value as McpAddTab;
  }

  private dialog(): NsbMcpDialog | null {
    return this.renderRoot.querySelector<NsbMcpDialog>("nsb-mcp-dialog");
  }

  /** Tick or untick; a catalog option that needs input opens the dialog instead of a tick. */
  private toggle(row: Row, on: boolean): void {
    const opt = row.item ? this.option(row.item) : undefined;
    if (on && row.item && opt?.needs_input && row.key === catalogKey(row.item)) {
      const i = row.item;
      this.dialog()?.openAdd(opt.input, opt.notes, { kind: "catalog", catalog: i.source_id, server: i.server, version: i.version });
      this.requestUpdate();
      return;
    }
    this.checked = on ? [...this.checked.filter((k) => k !== row.key), row.key] : this.checked.filter((k) => k !== row.key);
  }

  /** The dialog added a catalog server that needed input: tell the host, and list it as installed. */
  private dialogAdded(e: CustomEvent<McpSavedDetail>): void {
    e.stopPropagation();
    this.dispatchEvent(new CustomEvent<McpAddedDetail>("nsb-mcp-added", { detail: { entries: [e.detail.entry] }, bubbles: true, composed: true }));
    void this.load();
  }

  /** Read another tool's config `path` and list its servers (added to what was listed). */
  async scan(path: string): Promise<void> {
    this.scanning = true;
    try {
      const found = await mcpImportScan(path);
      const known = new Set(found.map(importKey));
      this.candidates = [...this.candidates.filter((c) => !known.has(importKey(c))), ...found];
      if (found.length === 0) notify({ tone: "info", title: "No MCP servers found", detail: path, source: MCP_SOURCE });
    } catch (err) {
      notifyError("Could not read the MCP servers", err, { source: MCP_SOURCE });
    } finally {
      this.scanning = false;
    }
  }

  /** Choose a config file (another tool's MCP config), then list its servers. */
  async choose(): Promise<void> {
    let path: string | null;
    try {
      path = picked(await openDialog({ multiple: false, directory: false, title: "Choose an MCP config file", filters: [{ name: "JSON or TOML", extensions: ["json", "toml"] }] }));
    } catch (err) {
      notifyError("Could not open the file picker", err, { source: MCP_SOURCE });
      return;
    }
    if (path) await this.scan(path);
  }

  /** The `mcp_add` item of a ticked key (null: a stored server, or a row no longer known). */
  private addItem(key: string): McpAddItem | null {
    if (key.startsWith("catalog:")) {
      const i = this.seen.get(key);
      const opt = i ? this.option(i) : undefined;
      if (!i || !opt) return null;
      return { input: { ...opt.input, id: null }, source: { kind: "catalog", catalog: i.source_id, server: i.server, version: i.version } };
    }
    if (key.startsWith("import:")) {
      const c = this.candidates.find((x) => importKey(x) === key);
      return c ? { input: { ...c.input, id: null }, source: { kind: "imported", from: c.from } } : null;
    }
    return null;
  }

  /**
   * Add every ticked server in one call (stored ones, in sandbox mode, are
   * passed on as they are); one notification says how it went. The added
   * ones are unticked; the sheet closes when none failed.
   */
  async submit(): Promise<void> {
    if (this.busy || this.checked.length === 0) return;
    const keys = [...this.checked];
    const stored = keys.flatMap((k) => {
      const id = installedId(k);
      const e = id === null ? undefined : this.installed.find((s) => s.id === id);
      return e ? [e] : [];
    });
    const toAdd = keys.flatMap((k) => {
      const item = this.addItem(k);
      return item ? [{ key: k, item }] : [];
    });
    this.busy = true;
    try {
      const results = toAdd.length === 0 ? [] : await mcpAdd(toAdd.map((t) => t.item));
      const failed = new Set<string>();
      const failures: AddFailure[] = [];
      const added: McpEntry[] = [];
      results.forEach((r, i) => {
        const key = toAdd[i]?.key ?? r.key;
        if (r.ok) added.push(r.ok);
        else {
          failed.add(key);
          failures.push({ name: toAdd[i]?.item.input.name ?? r.key, error: r.error ?? "not added" });
        }
      });
      notify(addNotice(added.length + stored.length, failures, this.mode === "sandbox" ? "Picked" : "Added"));
      this.checked = this.checked.filter((k) => failed.has(k));
      const entries = [...added, ...stored];
      if (entries.length > 0) this.dispatchEvent(new CustomEvent<McpAddedDetail>("nsb-mcp-added", { detail: { entries }, bubbles: true, composed: true }));
      if (failed.size === 0) this.open = false;
      else await this.load();
    } catch (err) {
      notifyError("Could not add the MCP servers", err, { source: MCP_SOURCE });
    } finally {
      this.busy = false;
    }
  }

  private renderOption(row: Row) {
    const i = row.item;
    if (!i || i.options.length === 0 || row.blocked !== undefined || row.key !== catalogKey(i)) return nothing;
    const opt = this.option(i);
    const hint = opt?.needs_input ? " · needs your input" : "";
    if (i.options.length === 1) return html`<span class="d opt-line">Runs via ${opt?.label}${hint}</span>`;
    const options: SelectOption[] = i.options.map((o, n) => ({ value: String(n), label: o.label }));
    return html`<div class="opt">
      <nsb-select
        size="sm"
        label="How ${row.name} runs"
        .options=${options}
        .value=${live(String(this.choice[row.key] ?? 0))}
        @change=${(e: CustomEvent<ValueDetail>) => {
          e.stopPropagation();
          this.choice = { ...this.choice, [row.key]: Number(e.detail.value) };
          const now = i.options[Number(e.detail.value)];
          if (now?.needs_input) this.checked = this.checked.filter((k) => k !== row.key);
        }}
      ></nsb-select>
    </div>`;
  }

  private renderRow(r: Row) {
    const on = this.checked.includes(r.key);
    return html`<div class="item" data-key=${r.key}>
      <nsb-checkbox
        label="Select ${r.name}"
        ?disabled=${r.blocked !== undefined}
        .checked=${live(on && r.blocked === undefined)}
        @change=${(e: CustomEvent<CheckedDetail>) => this.toggle(r, e.detail.checked)}
      ></nsb-checkbox>
      <div class="lab">
        <span class="nm">${r.name}</span>
        ${r.sub ? html`<span class="sub" title=${r.sub}>${r.sub}</span>` : nothing}
        ${r.error ? html`<span class="d err">${r.blocked}</span>` : html`<span class="d" title=${r.description}>${r.description}</span>`} ${this.renderOption(r)}
      </div>
      <span class="chips">
        ${r.blocked !== undefined && !r.error ? html`<nsb-chip class="installed">${r.blocked}</nsb-chip>` : nothing}
        ${r.chips.map((c) => html`<nsb-chip class="src">${c}</nsb-chip>`)}
      </span>
    </div>`;
  }

  private renderList(rows: Row[], empty: string) {
    if (rows.length === 0) return html`<div class="blank">${this.query.trim() ? "No MCP server matches the search." : empty}</div>`;
    return html`<div class="list">${rows.map((r) => this.renderRow(r))}</div>`;
  }

  private renderCatalog() {
    const c = this.catalog;
    return html`${this.loadError ? html`<div class="notice" role="alert">Could not read the catalog: ${this.loadError}</div>` : nothing}
      ${c && (c.offline || c.errors.length > 0)
        ? html`<div class="note offline" role="status">${c.errors.length > 0 ? c.errors.join(". ") : "A catalog could not be reached — offline"}</div>`
        : nothing}
      ${c === null && !this.loadError
        ? html`<div class="loading"><nsb-progress circular size="16" label="Loading the catalog"></nsb-progress></div>`
        : this.renderList(this.rows("catalog"), "No catalog servers. Switch a catalog on in Catalogs.")}`;
  }

  private renderImport() {
    if (this.scanning) return html`<div class="loading"><nsb-progress circular size="16" label="Reading the MCP servers"></nsb-progress></div>`;
    return this.renderList(this.rows("import"), "Pick another tool's MCP config above, or choose a file (JSON or TOML).");
  }

  /** The Import tab's buttons, on the tabs' line. */
  private renderImportActions() {
    return html`${this.locations.map(
        (l) => html`<nsb-button slot="actions" size="sm" class="location" title=${l.path} ?disabled=${this.scanning} @click=${() => void this.scan(l.path)}>${l.label}</nsb-button>`
      )}
      <nsb-button slot="actions" size="sm" class="choose-file" ?disabled=${this.scanning} @click=${() => void this.choose()}>Choose file</nsb-button>`;
  }

  private renderTab() {
    if (this.tab === "installed") return this.renderList(this.rows("installed"), "No MCP servers in the store yet.");
    if (this.tab === "catalog") return this.renderCatalog();
    return this.renderImport();
  }

  render() {
    const n = this.checked.length;
    const tabs: TabItem[] = (["installed", "catalog", "import"] as const).map((t) => ({ value: t, label: TAB_LABELS[t], count: this.rows(t).length }));
    return html`<nsb-sheet
        heading="Add MCP servers"
        sub=${this.mode === "sandbox" ? "Pick MCP servers for this sandbox; new ones are added to the store" : "Add MCP servers to the store; choose them per sandbox later"}
        .open=${this.open}
        ?persistent=${this.busy}
        @close=${(e: Event) => e.target === e.currentTarget && (this.open = false)}
      >
        ${this.open
          ? html`<div class="top">
              <!-- free text: a search matches any typed text -->
              <nsb-text-field
                class="search"
                type="search"
                label="Search MCP servers"
                placeholder="Search MCP servers…"
                .value=${live(this.query)}
                @input=${(e: CustomEvent<ValueDetail>) => this.typed(e.detail.value)}
              ></nsb-text-field>
              <nsb-tabs label="Add MCP servers from" .tabs=${tabs} .value=${this.tab} @change=${(e: CustomEvent<ValueDetail>) => this.tabChanged(e)}>
                ${this.tab === "import" ? this.renderImportActions() : nothing}
                <div slot=${this.tab}>${this.renderTab()}</div>
              </nsb-tabs>
            </div>`
          : nothing}
        <nsb-button slot="footer" data-close="cancel" ?disabled=${this.busy}>Cancel</nsb-button>
        <nsb-button slot="footer" class="add" variant="filled" ?loading=${this.busy} ?disabled=${n === 0 || this.busy} @click=${() => void this.submit()}>${addLabel(n)}</nsb-button>
      </nsb-sheet>
      <nsb-mcp-dialog @nsb-mcp-saved=${(e: CustomEvent<McpSavedDetail>) => this.dialogAdded(e)}></nsb-mcp-dialog>`;
  }
}

customElements.define("nsb-mcp-add-sheet", NsbMcpAddSheet);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-mcp-add-sheet": NsbMcpAddSheet;
  }
}
