import { LitElement, css, html, nothing } from "lit";
import { live } from "lit/directives/live.js";
import { notify } from "../notices";
import { errorText } from "../errors";
import { boxSizing } from "../styles/shared";
import { RULES, fieldRules, problem } from "../validation";
import { mcpAdd, mcpSave, mcpSetDefault, mcpTest } from "../ipc/mcp";
import type { McpEntry } from "../ipc/bindings/McpEntry";
import type { McpInput } from "../ipc/bindings/McpInput";
import type { McpSource } from "../ipc/bindings/McpSource";
import { MCP_SOURCE, blankInput, inputOf } from "../mcp";
import { MCP_CATALOG_EDIT_WARNING, fieldError, rowHint, rowPlaceholder, kvItems, kvRows, mcpInputChanged, testLine, type KvRow, type McpField } from "../mcp-page";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/checkbox";
import "@nanosandbox/ui/dialog";
import "@nanosandbox/ui/icon-button";
import "@nanosandbox/ui/row";
import "@nanosandbox/ui/segmented";
import "@nanosandbox/ui/switch";
import "@nanosandbox/ui/text-field";
import type { SegmentedOption } from "@nanosandbox/ui/segmented";
import type { CheckedDetail, NsbSwitch } from "@nanosandbox/ui/switch";
import type { ValueDetail } from "@nanosandbox/ui/text-field";
import { BAR_ICONS, barIcon, barIconStyles } from "./icons";
import { settingsStyles } from "./settings.styles";

/** `nsb-mcp-saved` (bubbling, composed): the server as saved or added. */
export interface McpSavedDetail {
  entry: McpEntry;
}

type Kind = "stdio" | "http" | "sse";

/** What the dialog edits: both transports' fields, so switching Local / Remote loses nothing. */
interface Form {
  id: string | null;
  name: string;
  description: string;
  kind: Kind;
  command: string;
  args: string[];
  env: KvRow[];
  url: string;
  headers: KvRow[];
  default: boolean;
}

const WHERE: SegmentedOption[] = [
  { value: "local", label: "Local" },
  { value: "remote", label: "Remote" }
];
const REMOTE: SegmentedOption[] = [
  { value: "http", label: "Streamable HTTP" },
  { value: "sse", label: "SSE" }
];

function formOf(input: McpInput, editing: boolean): Form {
  const t = input.transport;
  const base = { id: input.id, name: input.name, description: input.description, default: input.default, command: "", args: [] as string[], env: [] as KvRow[], url: "", headers: [] as KvRow[] };
  if (t.kind === "stdio") return { ...base, kind: "stdio", command: t.command, args: [...t.args], env: kvRows(t.env, editing) };
  return { ...base, kind: t.kind, url: t.url, headers: kvRows(t.headers, editing) };
}

function toInput(f: Form): McpInput {
  const transport: McpInput["transport"] =
    f.kind === "stdio" ? { kind: "stdio", command: f.command.trim(), args: [...f.args], env: kvItems(f.env) } : { kind: f.kind, url: f.url.trim(), headers: kvItems(f.headers) };
  return { id: f.id, name: f.name.trim(), description: f.description, transport, default: f.default };
}

/**
 * New MCP server / Edit (sketch 5o): Name (the MCP-name rule), Description,
 * Local or Remote (kit segmented; Remote also picks Streamable HTTP or SSE,
 * HTTP by default). Local: Command, Arguments (one per row, sent exactly as
 * typed) and Environment rows; Remote: URL and Header rows. Each env /
 * header row has a key, a value and a Secret tick; a secret the store keeps
 * shows an empty value ("Stored — leave empty to keep") and is sent as
 * `value: null`. *Default for all sandboxes*. Remote only: **Test
 * connection** (`mcp_test`, never stored) says "Connected: <name> <version>
 * · N tools" or why not, inline. Save goes through `mcp_save` (or, for a
 * catalog server that needed input, `mcp_add` with its catalog source);
 * a refusal that starts with "Name:", "URL:", "Command:", "Header:" or
 * "Variable:" goes under that field, any other stays in the dialog. Editing
 * a catalog server warns that it becomes Custom; an unchanged edit saves
 * nothing and a default-only change calls `mcp_set_default` (it stays a
 * catalog server). On success it closes, notifies and fires `nsb-mcp-saved`.
 */
export class NsbMcpDialog extends LitElement {
  static properties = {
    open: { state: true },
    form: { state: true },
    busy: { state: true },
    error: { state: true },
    fieldErrors: { state: true },
    fromCatalog: { state: true },
    notes: { state: true },
    testing: { state: true },
    test: { state: true }
  };

  open = false;
  form: Form = formOf(blankInput(), false);
  busy = false;
  /** A refusal that names no field. */
  error = "";
  /** Refusals by field. */
  fieldErrors: Partial<Record<McpField, string>> = {};
  /** The server being edited comes from a catalog (the warning shows). */
  fromCatalog = false;
  /** A catalog's description of each env variable / header (shown under its row). */
  notes: Record<string, string> = {};
  testing = false;
  /** Test connection's last line (null: not tested since the last change). */
  test: { ok: boolean; text: string } | null = null;
  /** What was loaded (Edit): Save compares against it. */
  private was: McpInput | null = null;
  /** Set when the dialog adds a catalog server that needed input: saved through `mcp_add` with this source. */
  private addSource: McpSource | null = null;

  static styles = [
    boxSizing,
    settingsStyles,
    barIconStyles,
    css`
      nsb-dialog {
        --dialog-width: 680px;
      }
      .warn {
        margin: 0 0 6px;
        padding: 6px 10px;
        border-radius: 6px;
        background: rgba(252, 211, 77, 0.08);
        color: var(--warn);
        font-size: 12px;
      }
      .notice.in-form {
        margin-top: 8px;
      }
      /* Hand-rolled rows: each field fills its grid column. */
      .grid {
        display: flex;
        flex-direction: column;
        gap: 6px;
        padding: 4px 0 10px;
      }
      .grid nsb-text-field {
        --nsb-control-width: 100%;
      }
      .kv {
        display: grid;
        grid-template-columns: minmax(0, 2fr) minmax(0, 3fr) auto auto;
        align-items: center;
        gap: 8px;
      }
      .arg {
        display: grid;
        grid-template-columns: minmax(0, 1fr) auto;
        align-items: center;
        gap: 8px;
      }
      .note {
        grid-column: 1 / -1;
        font-size: 11.5px;
        color: var(--text-muted);
      }
      .grid .err {
        font-size: 11.5px;
        color: var(--err);
      }
      .result {
        color: var(--text-muted);
      }
      .result.ok {
        color: var(--ok);
      }
      .result.bad {
        color: var(--err);
      }
    `
  ];

  private reset(input: McpInput, editing: boolean): void {
    this.form = formOf(input, editing);
    this.error = "";
    this.fieldErrors = {};
    this.test = null;
    this.notes = {};
    this.addSource = null;
  }

  /** Open on a new server (Local). */
  openNew(): void {
    this.reset(blankInput(), false);
    this.was = null;
    this.fromCatalog = false;
    this.open = true;
  }

  /** Open on `entry` (its stored secrets empty, kept unless retyped). */
  openEdit(entry: McpEntry): void {
    const input = inputOf(entry);
    this.reset(input, true);
    this.was = toInput(this.form);
    this.fromCatalog = entry.source.kind === "catalog";
    this.open = true;
  }

  /**
   * Open on a catalog server that needs input (its option's settings, secret
   * values empty, the catalog's notes under their rows); saving adds it
   * with `source`.
   */
  openAdd(input: McpInput, notes: Record<string, string>, source: McpSource): void {
    this.reset({ ...input, id: null }, false);
    this.notes = { ...notes };
    this.addSource = source;
    this.was = null;
    this.fromCatalog = false;
    this.open = true;
  }

  private patch(p: Partial<Form>): void {
    this.form = { ...this.form, ...p };
    this.error = "";
    this.fieldErrors = {};
    this.test = null;
  }

  private remote(): boolean {
    return this.form.kind !== "stdio";
  }

  private rowsKey(): "env" | "headers" {
    return this.remote() ? "headers" : "env";
  }

  private patchRow(i: number, p: Partial<KvRow>): void {
    const key = this.rowsKey();
    this.patch({ [key]: this.form[key].map((r, j) => (j === i ? { ...r, ...p } : r)) } as Partial<Form>);
  }

  private addRow(): void {
    const key = this.rowsKey();
    this.patch({ [key]: [...this.form[key], { key: "", value: "", secret: false, required: false, format: null, stored: false }] } as Partial<Form>);
  }

  private removeRow(i: number): void {
    const key = this.rowsKey();
    this.patch({ [key]: this.form[key].filter((_, j) => j !== i) } as Partial<Form>);
  }

  private invalid(): boolean {
    const f = this.form;
    if (problem(f.name, RULES.mcpName) !== "") return true;
    if (this.remote()) {
      if (problem(f.url, RULES.mcpUrl) !== "") return true;
      return f.headers.some((r) => problem(r.key, RULES.mcpHeader) !== "" || problem(r.value, RULES.envValue) !== "");
    }
    if (f.command.trim() === "") return true;
    return f.env.some((r) => r.key === "" || problem(r.key, RULES.useEnv) !== "" || problem(r.value, RULES.envValue) !== "");
  }

  /** Test connection (Remote): `mcp_test` against the settings as typed; the line shows inline. */
  async runTest(): Promise<void> {
    if (this.testing || !this.remote()) return;
    this.testing = true;
    this.test = null;
    try {
      this.test = testLine(await mcpTest(toInput(this.form)));
    } catch (err) {
      this.test = { ok: false, text: errorText(err) };
    } finally {
      this.testing = false;
    }
  }

  private refused(text: string): void {
    const { field, message } = fieldError(text);
    if (field === null) this.error = message;
    else this.fieldErrors = { [field]: message };
  }

  /** Save (only when something changed), close on success; a refusal stays in the dialog. */
  async submit(): Promise<void> {
    if (this.busy || this.invalid()) return;
    const input = toInput(this.form);
    if (this.was !== null && !mcpInputChanged(this.was, input)) {
      this.open = false;
      return;
    }
    this.busy = true;
    try {
      let entry: McpEntry;
      if (this.addSource !== null) {
        const [result] = await mcpAdd([{ input, source: this.addSource }]);
        if (!result?.ok) {
          this.refused(result?.error ?? "Not added");
          return;
        }
        entry = result.ok;
      } else {
        // Only the default changed: no save, so a catalog server keeps its source.
        const defaultOnly = this.was !== null && input.id !== null && !mcpInputChanged({ ...this.was, default: input.default }, input);
        entry = defaultOnly && input.id !== null ? await mcpSetDefault(input.id, input.default) : await mcpSave(input);
      }
      this.open = false;
      notify({ tone: "success", title: `${entry.name} ${input.id === null ? "added" : "saved"}`, source: MCP_SOURCE });
      this.dispatchEvent(new CustomEvent<McpSavedDetail>("nsb-mcp-saved", { detail: { entry }, bubbles: true, composed: true }));
    } catch (err) {
      this.refused(errorText(err));
    } finally {
      this.busy = false;
    }
  }

  /** Enter in a one-line kit field saves (its input is in the field's shadow root). */
  private enter(e: KeyboardEvent): void {
    if (e.key !== "Enter" || e.isComposing || e.keyCode === 229) return;
    e.preventDefault();
    void this.submit();
  }

  private renderKv(rows: KvRow[], remote: boolean) {
    const what = remote ? "header" : "variable";
    const err = this.fieldErrors[remote ? "header" : "variable"];
    if (rows.length === 0 && !err) return nothing;
    return html`<div class="grid ${remote ? "headers" : "env"}">
      ${rows.map(
        (r, i) => html`<div class="kv" data-key=${r.key}>
          ${remote
            ? html`<nsb-text-field
                class="key"
                mono
                label="Header ${i + 1} name"
                placeholder="Authorization"
                ${fieldRules(RULES.mcpHeader)}
                .value=${live(r.key)}
                @input=${(e: CustomEvent<ValueDetail>) => this.patchRow(i, { key: e.detail.value })}
                @keydown=${(e: KeyboardEvent) => this.enter(e)}
              ></nsb-text-field>`
            : html`<nsb-text-field
                class="key"
                mono
                label="Variable ${i + 1} name"
                placeholder="API_KEY"
                ${fieldRules(RULES.useEnv)}
                .value=${live(r.key)}
                @input=${(e: CustomEvent<ValueDetail>) => this.patchRow(i, { key: e.detail.value })}
                @keydown=${(e: KeyboardEvent) => this.enter(e)}
              ></nsb-text-field>`}
          <nsb-text-field
            class="value"
            mono
            type=${r.secret ? "password" : "text"}
            label="Value of ${r.key || `${what} ${i + 1}`}"
            placeholder=${rowPlaceholder(r)}
            ${fieldRules(RULES.envValue)}
            .value=${live(r.value)}
            @input=${(e: CustomEvent<ValueDetail>) => this.patchRow(i, { value: e.detail.value })}
            @keydown=${(e: KeyboardEvent) => this.enter(e)}
          ></nsb-text-field>
          <nsb-checkbox class="secret" .checked=${live(r.secret)} @change=${(e: CustomEvent<CheckedDetail>) => this.patchRow(i, { secret: e.detail.checked, stored: e.detail.checked && r.stored })}
            >Secret</nsb-checkbox
          >
          <nsb-icon-button label="Remove ${r.key || `${what} ${i + 1}`}" @click=${() => this.removeRow(i)}>${barIcon("x")}</nsb-icon-button>
          ${rowHint(r, this.notes[r.key]) ? html`<span class="note">${rowHint(r, this.notes[r.key])}</span>` : nothing}
        </div>`
      )}
      ${err ? html`<span class="err" role="alert">${err}</span>` : nothing}
    </div>`;
  }

  private renderArgs() {
    const args = this.form.args;
    if (args.length === 0) return nothing;
    return html`<div class="grid args">
      ${args.map(
        (a, i) => html`<div class="arg">
          <!-- free text: an argument is passed to the command exactly as typed -->
          <nsb-text-field
            class="argv"
            mono
            label="Argument ${i + 1}"
            .value=${live(a)}
            @input=${(e: CustomEvent<ValueDetail>) => this.patch({ args: args.map((x, j) => (j === i ? e.detail.value : x)) })}
            @keydown=${(e: KeyboardEvent) => this.enter(e)}
          ></nsb-text-field>
          <nsb-icon-button label="Remove argument ${i + 1}" @click=${() => this.patch({ args: args.filter((_, j) => j !== i) })}>${barIcon("x")}</nsb-icon-button>
        </div>`
      )}
    </div>`;
  }

  private renderLocal() {
    const f = this.form;
    return html`<nsb-row label="Command" help="Started by the agent inside the sandbox">
        <!-- free text: any program name or path; mcp_save checks it ("Command: …") -->
        <nsb-text-field
          class="command"
          mono
          required
          placeholder="npx"
          .error=${this.fieldErrors.command ?? ""}
          .value=${live(f.command)}
          @input=${(e: CustomEvent<ValueDetail>) => this.patch({ command: e.detail.value })}
          @keydown=${(e: KeyboardEvent) => this.enter(e)}
        ></nsb-text-field>
      </nsb-row>
      <nsb-row label="Arguments" help="One per row, passed exactly as typed">
        <nsb-button size="sm" class="add-arg" label="Add argument" @click=${() => this.patch({ args: [...f.args, ""] })}
          ><svg slot="icon" class="i" viewBox="0 0 16 16" aria-hidden="true">${BAR_ICONS.plus}</svg>Add argument</nsb-button
        >
      </nsb-row>
      ${this.renderArgs()}
      <nsb-row label="Environment" help="Variables the server starts with; tick Secret for tokens">
        <nsb-button size="sm" class="add-row" label="Add variable" @click=${() => this.addRow()}
          ><svg slot="icon" class="i" viewBox="0 0 16 16" aria-hidden="true">${BAR_ICONS.plus}</svg>Add variable</nsb-button
        >
      </nsb-row>
      ${this.renderKv(f.env, false)}`;
  }

  private renderRemote() {
    const f = this.form;
    return html`<nsb-row label="Transport" help="Streamable HTTP for current servers; SSE for older ones">
        <nsb-segmented class="transport" .options=${REMOTE} .value=${live(f.kind)} @change=${(e: CustomEvent<ValueDetail>) => this.patch({ kind: e.detail.value as Kind })}></nsb-segmented>
      </nsb-row>
      <nsb-row label="URL" help="The server's MCP endpoint">
        <nsb-text-field
          class="url"
          mono
          placeholder="https://mcp.example.com/mcp"
          ${fieldRules(RULES.mcpUrl)}
          .error=${this.fieldErrors.url ?? ""}
          .value=${live(f.url)}
          @input=${(e: CustomEvent<ValueDetail>) => this.patch({ url: e.detail.value })}
          @keydown=${(e: KeyboardEvent) => this.enter(e)}
        ></nsb-text-field>
      </nsb-row>
      <nsb-row label="Headers" help="Sent with every request; tick Secret for tokens">
        <nsb-button size="sm" class="add-row" label="Add header" @click=${() => this.addRow()}
          ><svg slot="icon" class="i" viewBox="0 0 16 16" aria-hidden="true">${BAR_ICONS.plus}</svg>Add header</nsb-button
        >
      </nsb-row>
      ${this.renderKv(f.headers, true)}
      <nsb-row label="Connection">
        <span slot="help" class="result ${this.test === null ? "" : this.test.ok ? "ok" : "bad"}" role="status"
          >${this.testing ? "Connecting…" : (this.test?.text ?? "Connects once with these settings; nothing is saved")}</span
        >
        <nsb-button size="sm" class="test" label="Test connection" ?loading=${this.testing} ?disabled=${this.testing || problem(f.url, RULES.mcpUrl) !== ""} @click=${() => void this.runTest()}>Test connection</nsb-button>
      </nsb-row>`;
  }

  render() {
    const f = this.form;
    const add = f.id === null;
    return html`<nsb-dialog heading=${add ? "New MCP server" : `Edit ${this.was?.name ?? f.name}`} .open=${this.open} ?persistent=${this.busy} @close=${(e: Event) => e.target === e.currentTarget && (this.open = false)}>
      A server that gives the agent tools. Secrets stay on this computer until a sandbox uses the server.
      <div slot="body">
        ${this.fromCatalog ? html`<div class="warn" role="note">${MCP_CATALOG_EDIT_WARNING}</div>` : nothing}
        <nsb-row label="Name" help="Letters, digits, - and _; its key in the agent's config">
          <nsb-text-field
            class="name"
            mono
            autofocus
            placeholder="github"
            ${fieldRules(RULES.mcpName)}
            .error=${this.fieldErrors.name ?? ""}
            .value=${live(f.name)}
            @input=${(e: CustomEvent<ValueDetail>) => this.patch({ name: e.detail.value })}
            @keydown=${(e: KeyboardEvent) => this.enter(e)}
          ></nsb-text-field>
        </nsb-row>
        <nsb-row label="Description" help="Optional; shown in the lists">
          <!-- free text: any wording -->
          <nsb-text-field
            class="description"
            placeholder="Issues and pull requests"
            .value=${live(f.description)}
            @input=${(e: CustomEvent<ValueDetail>) => this.patch({ description: e.detail.value })}
            @keydown=${(e: KeyboardEvent) => this.enter(e)}
          ></nsb-text-field>
        </nsb-row>
        <nsb-row label="Runs" help="Local: a command in the sandbox. Remote: a URL it connects to">
          <nsb-segmented
            class="where"
            .options=${WHERE}
            .value=${live(this.remote() ? "remote" : "local")}
            @change=${(e: CustomEvent<ValueDetail>) => this.patch({ kind: e.detail.value === "remote" ? "http" : "stdio" })}
          ></nsb-segmented>
        </nsb-row>
        ${this.remote() ? this.renderRemote() : this.renderLocal()}
        <nsb-row label="Default for all sandboxes" help="Every sandbox gets it unless it leaves it out">
          <nsb-switch class="default" .checked=${live(f.default)} @change=${(e: Event) => this.patch({ default: (e.currentTarget as NsbSwitch).checked })}></nsb-switch>
        </nsb-row>
        ${this.error ? html`<div class="notice in-form" role="alert">${this.error}</div>` : nothing}
      </div>
      <nsb-button slot="actions" data-close="cancel" ?disabled=${this.busy}>Cancel</nsb-button>
      <nsb-button slot="actions" class="save" variant="filled" ?loading=${this.busy} ?disabled=${this.busy || this.invalid()} @click=${() => void this.submit()}
        >${add ? "Add server" : "Save"}</nsb-button
      >
    </nsb-dialog>`;
  }
}

customElements.define("nsb-mcp-dialog", NsbMcpDialog);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-mcp-dialog": NsbMcpDialog;
  }
}
