import { LitElement, css, html, nothing } from "lit";
import { boxSizing } from "../styles/shared";
import { modHeld, shortcut } from "../keymap";
import type { AgentOption } from "../ipc/bindings/AgentOption";
import type { NewAgentReq } from "../ipc/bindings/NewAgentReq";
import type { RecentProject as RecentProjectEntry } from "../ipc/bindings/RecentProject";
import type { SandboxDefaults } from "../ipc/bindings/SandboxDefaults";
import { agentAddCommand, agentCreate, agentsCatalog, envKeys, projectStatus, toApiError } from "../ipc/client";
import {
  PERMISSIONS,
  agentSubtitle,
  emptyRequest,
  gbToMb,
  isEnvKey,
  mbToGb,
  optional,
  positiveInt,
  visibleAgents
} from "../new-agent";

/** Detail of `nsb-created`: the new (loading) pane. */
export interface CreatedDetail {
  paneId: number;
}

/**
 * The New sandbox sheet (sketch screen 3 `#new`): `/add` as a form. Agent
 * cards, then model / project / branch / mode / resources / permissions /
 * secrets, the equivalent `/add …` line, and Create. Secrets are key NAMES
 * only (configured provider keys shown with ●; values never reach the page).
 * Fires `nsb-close` and `nsb-created` (detail: {@link CreatedDetail}).
 */
export class NsbNewAgent extends LitElement {
  static properties = {
    catalog: { attribute: false },
    recent: { attribute: false },
    initial: { attribute: false },
    defaults: { attribute: false },
    req: { state: true },
    memoryGb: { state: true },
    command: { state: true },
    commandNote: { state: true },
    projectInfo: { state: true },
    envStatus: { state: true },
    error: { state: true },
    busy: { state: true },
    allAgents: { state: true },
    adding: { state: true }
  };

  /** Agents to offer; loaded on connect when not given. */
  catalog: AgentOption[] = [];
  recent: RecentProjectEntry[] = [];
  /** Prefill (e.g. a project picked from Recent projects). */
  initial: Partial<NewAgentReq> = {};
  /**
   * Settings → Sandbox defaults: used for anything `initial` leaves out.
   * Changing a field in the sheet never changes them.
   */
  defaults: SandboxDefaults | null = null;

  req: NewAgentReq = emptyRequest("claude");
  /** The memory field's text (GB). */
  memoryGb = "";
  /** The `/add …` preview. */
  command = "";
  /**
   * Why the form has no `/add` line (a value with spaces: the shared parser
   * has no quoting), shown instead of a broken line; copy is disabled.
   */
  commandNote: string | null = null;
  projectInfo: string | null = null;
  /** Configured flag per picked `use_env` key. */
  envStatus: Record<string, boolean> = {};
  error: string | null = null;
  busy = false;
  allAgents = false;
  adding = false;

  private commandSeq = 0;
  private projectSeq = 0;
  private readonly onKey = (e: KeyboardEvent) => this.handleKey(e);

  static styles = css`
    ${boxSizing}
    :host {
      display: block;
      width: 640px;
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
    }
    header .kbd {
      margin-left: auto;
    }
    .stepper {
      display: flex;
      gap: 6px;
      padding: 4px 18px 12px;
      font-size: 11.5px;
      color: var(--text-muted);
    }
    .stepper span {
      padding: 2px 8px;
      border-radius: 999px;
      border: 1px solid var(--border);
    }
    .stepper .on {
      color: var(--text);
      border-color: var(--border-focus);
    }
    .stepper .done {
      color: var(--ok);
    }
    .stepper button {
      margin-left: auto;
      border: 0;
      background: transparent;
      color: var(--text-muted);
      font: inherit;
      cursor: pointer;
      padding: 2px 0;
    }
    .agents {
      display: grid;
      grid-template-columns: repeat(4, 1fr);
      gap: 8px;
      padding: 0 18px;
    }
    .ag {
      border: 1px solid var(--border);
      border-radius: 8px;
      padding: 10px;
      background: var(--bg-elevated);
      text-align: left;
      color: var(--text);
      font: inherit;
      cursor: pointer;
      min-width: 0;
    }
    .ag.on {
      border-color: var(--border-focus);
      background: rgba(var(--accent-rgb), 0.07);
    }
    .ag b {
      display: block;
      font-size: 13px;
      font-weight: 600;
    }
    .ag span {
      display: block;
      line-height: 18.85px;
      font-size: 11px;
      color: var(--text-muted);
      white-space: nowrap;
      overflow: hidden;
      text-overflow: ellipsis;
    }
    .form {
      display: grid;
      grid-template-columns: 120px 1fr;
      gap: 10px 14px;
      padding: 16px 18px;
      align-items: center;
      font-size: 12.5px;
    }
    .form > label {
      color: var(--text-muted);
    }
    .field {
      display: flex;
      align-items: center;
      gap: 4px;
      border: 1px solid var(--border);
      background: var(--bg-input);
      border-radius: 6px;
      padding: 5px 10px;
      color: var(--text-muted);
      font-size: 12px;
      min-width: 0;
    }
    .field:focus-within {
      border-color: var(--border-focus);
    }
    .field input,
    .field select,
    .field textarea {
      min-width: 0;
      border: 0;
      outline: 0;
      padding: 0;
      background: transparent;
      color: inherit;
      font: inherit;
      field-sizing: content;
    }
    .field select {
      appearance: none;
      -webkit-appearance: none;
      cursor: pointer;
    }
    .field input::placeholder,
    .field textarea::placeholder {
      color: var(--text-muted);
      opacity: 1;
    }
    .field input[type="number"]::-webkit-inner-spin-button,
    .field input::-webkit-calendar-picker-indicator {
      display: none !important;
    }
    .field .grow {
      flex: 1;
    }
    .field textarea {
      flex: 1;
      resize: vertical;
      min-height: 3em;
    }
    .muted {
      color: var(--text-muted);
    }
    .info {
      margin-left: 6px;
      white-space: nowrap;
    }
    .seg {
      display: flex;
      width: max-content;
      border: 1px solid var(--border);
      border-radius: 6px;
      overflow: hidden;
    }
    .seg button {
      padding: 4px 10px;
      font: 12px/1.45 var(--sans);
      color: var(--text-muted);
      background: transparent;
      border: 0;
      cursor: pointer;
    }
    .seg button.on {
      background: var(--bg-elevated);
      color: var(--text);
    }
    .res {
      display: flex;
      gap: 8px;
    }
    .res .field {
      flex: 1;
    }
    .chips {
      display: flex;
      flex-wrap: wrap;
      gap: 6px;
      align-items: center;
    }
    .chip {
      font: 10.5px var(--mono);
      padding: 0 6px;
      border-radius: 4px;
      border: 1px solid var(--border);
      color: var(--text-subtle);
      background: transparent;
      line-height: 1.45;
    }
    button.chip {
      cursor: pointer;
    }
    .chip.add {
      color: var(--text-muted);
    }
    .chip input {
      width: 16ch;
      border: 0;
      outline: 0;
      padding: 0;
      background: transparent;
      color: var(--text);
      font: inherit;
    }
    .cmdline {
      margin: 0 18px;
      padding: 8px 10px;
      border: 1px dashed var(--border);
      border-radius: 6px;
      font: 11.5px/1.45 var(--mono);
      color: var(--text-muted);
      overflow-wrap: break-word;
    }
    .cmdline code {
      font: inherit;
    }
    /* Wrap between tokens only, never inside one such as --use-env. */
    .cmdline .tok {
      white-space: nowrap;
    }
    /* Floats on the command's last line, like the sketch. */
    .cmdline.note {
      font-family: var(--sans);
    }
    .cmdline button:disabled {
      opacity: 0.5;
      cursor: default;
    }
    .cmdline button {
      float: right;
      margin-left: 10px;
      border: 0;
      background: transparent;
      color: inherit;
      font: inherit;
      cursor: pointer;
      padding: 0;
      white-space: nowrap;
    }
    .error {
      margin: 10px 18px 0;
      color: var(--err);
      font-size: 12px;
      white-space: pre-wrap;
    }
    footer {
      display: flex;
      gap: 8px;
      justify-content: flex-end;
      padding: 14px 18px;
      border-top: 1px solid var(--border-subtle);
      margin-top: 14px;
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
    .btn.ghost {
      background: transparent;
    }
    .btn:disabled {
      opacity: 0.6;
      cursor: default;
    }
  `;

  connectedCallback(): void {
    super.connectedCallback();
    window.addEventListener("keydown", this.onKey, true);
    this.reset();
    if (this.catalog.length === 0) void this.loadCatalog();
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    window.removeEventListener("keydown", this.onKey, true);
  }

  private async loadCatalog(): Promise<void> {
    try {
      this.catalog = await agentsCatalog();
      this.applyAgentDefaults();
    } catch (err) {
      this.error = `Could not load the agents: ${toApiError(err).message}`;
    }
  }

  /** Start from `initial`, then the saved defaults, then the agent's own. */
  reset(): void {
    const d = this.defaults;
    const saved = d?.agent && (this.catalog.length === 0 || this.catalog.some((a) => a.name === d.agent)) ? d.agent : null;
    const agent = this.initial.agent ?? saved ?? this.catalog[0]?.name ?? "claude";
    this.req = {
      ...emptyRequest(agent),
      project: this.recent[0]?.path ?? null,
      timeout_secs: d?.timeout_secs ?? null,
      permissions: d?.permissions ?? null,
      ...this.initial
    };
    this.applyAgentDefaults();
  }

  private option(): AgentOption | undefined {
    return this.catalog.find((a) => a.name === this.req.agent);
  }

  /** Model, cpus and memory follow the chosen agent unless set explicitly. */
  private applyAgentDefaults(): void {
    const a = this.option();
    if (!a) {
      this.refresh();
      return;
    }
    const d = this.defaults;
    this.req = {
      ...this.req,
      model: this.initial.model ?? (this.req.model && a.models.includes(this.req.model) ? this.req.model : (d?.models[a.name] ?? a.default_model)),
      cpus: this.initial.cpus ?? d?.cpus ?? a.cpus,
      memory_mb: this.initial.memory_mb ?? d?.memory_mb ?? a.memory_mb
    };
    this.memoryGb = mbToGb(this.req.memory_mb ?? a.memory_mb);
    this.refresh();
  }

  protected updated(changed: Map<PropertyKey, unknown>): void {
    if (changed.has("catalog") && changed.get("catalog") !== undefined) {
      // A saved default agent the catalog does not offer falls back to the first.
      const first = this.catalog[0];
      if (first && this.initial.agent === undefined && !this.catalog.some((a) => a.name === this.req.agent)) {
        this.req = { ...this.req, agent: first.name, model: null };
      }
      this.applyAgentDefaults();
    }
  }

  private set(patch: Partial<NewAgentReq>): void {
    this.req = { ...this.req, ...patch };
    this.error = null;
    this.refresh(patch);
  }

  /** Re-derive the `/add` preview and, when the project changed, its status. */
  private refresh(patch?: Partial<NewAgentReq>): void {
    const seq = ++this.commandSeq;
    agentAddCommand(this.req)
      .then((line) => {
        if (seq !== this.commandSeq) return;
        this.command = line;
        this.commandNote = null;
      })
      .catch((err: unknown) => {
        if (seq !== this.commandSeq) return;
        const e = toApiError(err);
        this.command = "";
        this.commandNote = e.code === "Conflict" ? e.message : `Preview unavailable: ${e.message}`;
      });
    if (!patch || "project" in patch) void this.loadProjectInfo();
    if (!patch || "use_env" in patch) void this.loadEnvStatus();
  }

  private async loadProjectInfo(): Promise<void> {
    const seq = ++this.projectSeq;
    const project = this.req.project;
    if (!project) {
      this.projectInfo = null;
      return;
    }
    try {
      const info = await projectStatus(project);
      if (seq === this.projectSeq) this.projectInfo = info;
    } catch (err) {
      if (seq === this.projectSeq) this.projectInfo = toApiError(err).code === "NotFound" ? "not found" : null;
    }
  }

  private async loadEnvStatus(): Promise<void> {
    const keys = this.req.use_env;
    if (keys.length === 0) return;
    try {
      const status = await envKeys(keys);
      this.envStatus = Object.fromEntries(status.map((s) => [s.key, s.configured]));
    } catch (err) {
      console.warn(`nanosb: env_keys failed: ${toApiError(err).message}`);
    }
  }

  private chooseAgent(name: string): void {
    this.req = { ...this.req, agent: name, model: null };
    this.initial = { ...this.initial, model: undefined, cpus: undefined, memory_mb: undefined };
    this.error = null;
    this.applyAgentDefaults();
  }

  private handleKey(e: KeyboardEvent): void {
    if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      this.close();
    } else if (e.key === "Enter" && modHeld(e)) {
      e.preventDefault();
      e.stopPropagation();
      void this.submit();
    }
  }

  close(): void {
    this.dispatchEvent(new CustomEvent("nsb-close", { bubbles: true, composed: true }));
  }

  /** Create the agent; on success the sheet's owner closes it. */
  async submit(): Promise<void> {
    if (this.busy) return;
    this.busy = true;
    this.error = null;
    try {
      const paneId = await agentCreate(this.req);
      this.dispatchEvent(new CustomEvent<CreatedDetail>("nsb-created", { detail: { paneId }, bubbles: true, composed: true }));
    } catch (err) {
      this.error = toApiError(err).message;
    } finally {
      this.busy = false;
    }
  }

  private async copyCommand(): Promise<void> {
    try {
      await navigator.clipboard.writeText(this.command);
    } catch (err) {
      this.error = `Could not copy: ${toApiError(err).message}`;
    }
  }

  private addEnvKey(e: KeyboardEvent): void {
    const input = e.target as HTMLInputElement;
    if (e.key === "Escape") {
      e.stopPropagation();
      this.adding = false;
      return;
    }
    if (e.key !== "Enter") return;
    e.preventDefault();
    const key = input.value.trim();
    if (!isEnvKey(key)) {
      this.error = `'${key}' is not an environment key name`;
      return;
    }
    if (!this.req.use_env.includes(key)) this.set({ use_env: [...this.req.use_env, key] });
    this.adding = false;
  }

  private renderAgents() {
    const cards = visibleAgents(this.catalog, this.allAgents);
    return html`<div class="agents" role="radiogroup" aria-label="Agent">
      ${cards.map(
        (a) => html`<button
          class="ag ${a.name === this.req.agent ? "on" : ""}"
          role="radio"
          aria-checked=${a.name === this.req.agent}
          @click=${() => this.chooseAgent(a.name)}
        >
          <b>${a.label}</b><span>${agentSubtitle(a)}</span>
        </button>`
      )}
    </div>`;
  }

  private renderSecrets() {
    const configured = (this.option()?.providers ?? []).filter((p) => p.configured).map((p) => p.key);
    const picked = this.req.use_env.filter((k) => !configured.includes(k));
    return html`<div class="chips">
      ${configured.map((k) => html`<span class="chip" title="Found by the app (environment, login shell or keychain — Settings → Provider keys)">${k} ●</span>`)}
      ${picked.map(
        (k) => html`<button
          class="chip"
          title=${this.envStatus[k] === false ? "Not found in the app's environment, login shell or keychain — click to remove" : "Passed with --use-env — click to remove"}
          @click=${() => this.set({ use_env: this.req.use_env.filter((x) => x !== k) })}
        >
          ${k} ${this.envStatus[k] === false ? "○" : "●"}
        </button>`
      )}
      ${this.adding
        ? html`<span class="chip add"><input aria-label="Environment key" placeholder="KEY_NAME" autofocus @keydown=${(e: KeyboardEvent) => this.addEnvKey(e)} /></span>`
        : html`<button class="chip add" @click=${() => (this.adding = true)}>＋ add</button>`}
    </div>`;
  }

  private renderForm() {
    const r = this.req;
    const headless = r.headless_prompt !== null;
    const models = this.option()?.models ?? [];
    return html`<div class="form">
      <label for="model">Model</label>
      <label class="field">
        <input id="model" list="models" placeholder="agent default" .value=${r.model ?? ""} @change=${(e: Event) => this.set({ model: optional((e.target as HTMLInputElement).value) })} />▾
        <datalist id="models">${models.map((m) => html`<option value=${m}></option>`)}</datalist>
      </label>
      <label for="project">Project</label>
      <label class="field">
        <input id="project" list="recent" placeholder="no project" .value=${r.project ?? ""} @change=${(e: Event) => this.set({ project: optional((e.target as HTMLInputElement).value) })} />▾
        ${this.projectInfo ? html`<span class="info">(${this.projectInfo})</span>` : nothing}
        <datalist id="recent">${this.recent.map((p) => html`<option value=${p.path}></option>`)}</datalist>
      </label>
      <label for="branch">Branch</label>
      <label class="field">
        <input id="branch" class="grow" placeholder="nanosb/<auto>" .value=${r.branch ?? ""} @change=${(e: Event) => this.set({ branch: optional((e.target as HTMLInputElement).value) })} />
      </label>
      <label>Mode</label>
      <div class="seg" role="radiogroup" aria-label="Mode">
        <button class=${headless ? "" : "on"} role="radio" aria-checked=${!headless} @click=${() => this.set({ headless_prompt: null })}>Interactive</button>
        <button class=${headless ? "on" : ""} role="radio" aria-checked=${headless} @click=${() => this.set({ headless_prompt: r.headless_prompt ?? "" })}>Headless (-p)</button>
      </div>
      ${headless
        ? html`<label for="prompt">Prompt</label>
            <label class="field">
              <textarea id="prompt" placeholder="the task for the agent" .value=${r.headless_prompt ?? ""} @change=${(e: Event) => this.set({ headless_prompt: (e.target as HTMLTextAreaElement).value })}></textarea>
            </label>`
        : nothing}
      <label>Resources</label>
      <div class="res">
        <label class="field" title="vCPUs"
          ><input aria-label="vCPUs" type="number" min="1" .value=${r.cpus === null ? "" : String(r.cpus)} @change=${(e: Event) => this.set({ cpus: positiveInt((e.target as HTMLInputElement).value) })} />vCPU</label
        >
        <label class="field" title="Memory"
          ><input aria-label="Memory (GB)" type="number" min="0.5" step="0.5" .value=${this.memoryGb} @change=${(e: Event) => {
            this.memoryGb = (e.target as HTMLInputElement).value;
            this.set({ memory_mb: gbToMb(this.memoryGb) });
          }} />GB</label
        >
        <label class="field" title="Timeout in seconds (blank: none)"
          ><input aria-label="Timeout (seconds)" type="number" min="1" placeholder="no timeout" .value=${r.timeout_secs === null ? "" : String(r.timeout_secs)} @change=${(e: Event) => this.set({ timeout_secs: positiveInt((e.target as HTMLInputElement).value) })} />${r.timeout_secs === null ? nothing : "s"}</label
        >
      </div>
      <label for="permissions">Permissions</label>
      <label class="field">
        <select id="permissions" @change=${(e: Event) => this.set({ permissions: (e.target as HTMLSelectElement).value === "default" ? null : (e.target as HTMLSelectElement).value })}>
          ${PERMISSIONS.map((p) => html`<option value=${p} ?selected=${(r.permissions ?? "default") === p}>${p}</option>`)}
        </select>
        ▾
      </label>
      <label>Secrets</label>
      ${this.renderSecrets()}
    </div>`;
  }

  render() {
    const chosen = this.option() !== undefined;
    return html`<div role="dialog" aria-modal="true" aria-labelledby="new-title">
      <header><h3 id="new-title">New sandbox</h3><span class="kbd">esc</span></header>
      <div class="stepper">
        <span class=${chosen ? "done" : "on"}>${chosen ? "✓ " : ""}Agent</span>
        <span class=${chosen && !this.busy ? "on" : this.busy ? "done" : ""}>${this.busy ? "✓ " : ""}Configure</span>
        <span class=${this.busy ? "on" : ""}>Review</span>
        ${this.catalog.length > 4
          ? html`<button @click=${() => (this.allAgents = !this.allAgents)}>${this.allAgents ? "Fewer agents ▴" : `All agents (${this.catalog.length}) ▾`}</button>`
          : nothing}
      </div>
      ${this.renderAgents()} ${this.renderForm()}
      ${this.commandNote === null
        ? html`<div class="cmdline"><code>$ ${this.command.split(" ").map((t) => html`<span class="tok">${t}</span> `)}</code><button @click=${() => void this.copyCommand()}>⧉ copy</button></div>`
        : html`<div class="cmdline note" role="note">${this.commandNote} <button disabled title="Nothing to copy">⧉ copy</button></div>`}
      ${this.error ? html`<div class="error" role="alert">${this.error}</div>` : nothing}
      <footer>
        <button class="btn ghost" @click=${() => this.close()}>Cancel</button>
        <button class="btn primary" ?disabled=${this.busy || !chosen} @click=${() => void this.submit()}>
          ${this.busy ? "Creating…" : `Create & open terminal ${shortcut("↵")}`}
        </button>
      </footer>
    </div>`;
  }
}

customElements.define("nsb-new-agent", NsbNewAgent);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-new-agent": NsbNewAgent;
  }
}
