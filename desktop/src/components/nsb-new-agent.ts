import { LitElement, html, nothing } from "lit";
import { errorText, openSettings } from "../errors";
import { live } from "lit/directives/live.js";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/chip";
import "@nanosandbox/ui/combobox";
import "@nanosandbox/ui/icon-button";
import "@nanosandbox/ui/segmented";
import "@nanosandbox/ui/select";
import "@nanosandbox/ui/text-field";
import "@nanosandbox/ui/tooltip";
import { NsbCombobox } from "@nanosandbox/ui/combobox";
import { NsbSelect } from "@nanosandbox/ui/select";
import type { ProjectSetup } from "../ipc/bindings/ProjectSetup";
import type { NsbTextField, ValueDetail } from "@nanosandbox/ui/text-field";
import { newAgentStyles } from "./nsb-new-agent.styles";
import { barIcon } from "./icons";
import "./nsb-agent-icon";
import { modHeld } from "../keymap";
import type { AgentOption } from "../ipc/bindings/AgentOption";
import type { NewAgentReq } from "../ipc/bindings/NewAgentReq";
import type { RecentProject as RecentProjectEntry } from "../ipc/bindings/RecentProject";
import type { SandboxDefaults } from "../ipc/bindings/SandboxDefaults";
import { agentAddCommand, agentCheck, agentCreate, agentsCatalog, envKeys, projectSetupGet, projectStatus, runtimeFiles, toApiError } from "../ipc/client";
import type { CreateCheck } from "../ipc/bindings/CreateCheck";
import type { RuntimeFiles } from "../ipc/bindings/RuntimeFiles";
import { filesBlock } from "../runtime-state";
import type { EntryPicks } from "../ipc/bindings/EntryPicks";
import type { PickRow } from "../ipc/bindings/PickRow";
import { storeImportPreview, storeList } from "../ipc/env";
import { rowsFromStores } from "../entry-picks";
import { pickEnvFile } from "./nsb-env-editor";
import "./nsb-entry-picker";
import "./nsb-skill-picker";
import "./nsb-artifact-picker";
import type { ArtifactPicks } from "../ipc/bindings/ArtifactPicks";
import "./nsb-mcp-picker";
import { mcpList } from "../ipc/mcp";
import type { McpEntry } from "../ipc/bindings/McpEntry";
import { NO_MCP_TEXT, agentHasMcp } from "../mcp";
import { effectiveMcpIds } from "../mcp-picks";
import { connectNotice } from "../mcp-check";
import { MCP_CHANGED_EVENT, type McpChangedDetail } from "../mcp-sync";
import { notify } from "../notices";
import { skillsList } from "../ipc/skills";
import type { SkillEntry } from "../ipc/bindings/SkillEntry";
import { UNSUPPORTED_AGENT, skillsSupported } from "../skill-picks";
import {
  BRANCH_PLACEHOLDER,
  EMPTY_HELP,
  FOLDER_HELP,
  HOME_ANSWERS,
  HEADLESS_HELP,
  type HomeAnswer,
  type TimeoutUnit,
  UNIT_SECS,
  addLineLeavesOut,
  addLineNote,
  agentSubtitle,
  checkText,
  convertTimeout,
  credentialState,
  SOURCE_TEXT,
  droppedPicksNote,
  emptyRequest,
  homeAnswerHelp,
  homeInUse,
  homeKept,
  knownPicks,
  missingKeysMessage,
  missingSecretMessage,
  namePlaceholder,
  optional,
  permissionHelp,
  permissionOptions,
  resourcesSummary,
  projectIsGit,
  projectName,
  setupHelp,
  projectModes,
  STARTS,
  timeoutFromSecs,
  timeoutToSecs,
  timeoutUnits,
  visibleAgents
} from "../new-agent";
import { CUSTOM, SIZES, sizeName, sizeOptions } from "../sizes";
import { RULES, fieldRules, gbToMb, hostLimits, modelNote, normalizeMemory, mbToGb, numberOrNull, problem } from "../validation";

/** How long the sheet waits after a change before `agent_check`. */
const CHECK_DELAY_MS = 300;

/** The Mode segments. */
const MODES = [
  { value: "interactive", label: "Interactive" },
  { value: "headless", label: "Headless (-p)" }
];

/** A kit control's `change` / `input` value. */
const eventValue = (e: Event) => (e as CustomEvent<ValueDetail>).detail.value;

/** Detail of `nsb-created`: the new (loading) pane. */
export interface CreatedDetail {
  paneId: number;
}

/**
 * The New sandbox sheet (sketch screen 3 `#new`): `/add` as a form. Agent
 * cards, then model / start with (a project, or empty) / project / project as (Git repo: a clone on a branch;
 * Folder: the folder itself, no branch; Git repo is off for a folder that
 * is not a git repository, and the default follows the folder) / branch /
 * mode / resources / permissions /
 * provider keys / secrets & variables, the equivalent `/add …` line, and
 * Create. The agents and fields scroll inside the sheet; the header, the
 * `/add` line and the buttons stay in view.
 * Provider keys are key NAMES only (configured ones shown with a filled
 * dot; values never reach the page). Secrets & variables is the sandbox picker
 * (`nsb-entry-picker`, sketch 3c) over the Secrets and Environment stores:
 * Create sends its picks (entry ids, never a value). Skills, the last
 * group, is the skill picker (`nsb-skill-picker`, as the sandbox panel's):
 * Create sends its picks as `skills` (an oh-my agent can't use skills: a
 * note, the boxes off). MCP servers, after it, is the MCP picker
 * (`nsb-mcp-picker`): Create sends its picks as `mcp` (Aider and the oh-my
 * agents can't use MCP servers: a note, the boxes off). Ticking a remote
 * server checks it at once (its row then ends in Connect or Add token);
 * Create never waits for a check, and afterwards one notification names
 * the servers still waiting for the user.
 * Fires `nsb-close`, `nsb-created` (detail: {@link CreatedDetail}) and
 * `nsb-open-pane` (detail: the sandbox that uses the project's home).
 */
export class NsbNewAgent extends LitElement {
  static properties = {
    catalog: { attribute: false },
    recent: { attribute: false },
    initial: { attribute: false },
    defaults: { attribute: false },
    req: { state: true },
    memoryGb: { state: true },
    memoryNote: { state: true },
    cpusText: { state: true },
    timeoutText: { state: true },
    timeoutUnit: { state: true },
    resourcesOpen: { state: true },
    checking: { state: true },
    command: { state: true },
    commandNote: { state: true },
    projectInfo: { state: true },
    startEmpty: { state: true },
    projectProblem: { state: true },
    artifactsProblem: { state: true },
    check: { state: true },
    droppedPicks: { state: true },
    envStatus: { state: true },
    error: { state: true },
    busy: { state: true },
    allAgents: { state: true },
    envRows: { state: true },
    skills: { state: true },
    mcpServers: { state: true },
    setupFrom: { state: true },
    files: { state: true },
    homeAnswer: { state: true }
  };

  /** What to do when another sandbox uses the project's home; asked only then. */
  homeAnswer: HomeAnswer = "copy";

  /** The runtime files sandboxes need that are missing (`runtime_files`): Create waits for them. */
  files: RuntimeFiles | null = null;

  /** Agents to offer; loaded on connect when not given. */
  catalog: AgentOption[] = [];
  recent: RecentProjectEntry[] = [];
  /** Prefill (e.g. a project picked from Recent projects). */
  initial: Partial<NewAgentReq> = {};
  /**
   * Settings → Sandboxes: used for anything `initial` leaves out.
   * Changing a field in the sheet never changes them.
   */
  defaults: SandboxDefaults | null = null;

  req: NewAgentReq = emptyRequest("claude");
  /** The memory field's text (GB). */
  memoryGb = "";
  /** Why the memory shown differs from the saved / agent value ("" when it does not). */
  memoryNote = "";
  /** The vCPUs and timeout fields' text (the request takes them once valid). */
  cpusText = "";
  timeoutText = "";
  /** The timeout field's unit (the request takes seconds). */
  timeoutUnit: TimeoutUnit = "minutes";
  /**
   * Resources are open: by Edit, by a value typed in them, or once they
   * opened by themselves ({@link resourcesShown}); they stay open for this
   * sheet, so a field never hides while it is being typed in.
   */
  resourcesOpen = false;
  /** Custom was chosen: it stays, also while the numbers are those of a named size. */
  private customSize = false;
  /** An `agent_check` for the current agent / model / mode is on its way: Credentials says Checking… and Create waits. */
  checking = true;
  /** The Interactive permission level, kept while the mode is Headless. */
  private interactivePermissions: string | null = null;
  /** The `/add …` preview. */
  command = "";
  /**
   * Why the form has no `/add` line (a value with spaces: the shared parser
   * has no quoting), shown instead of a broken line; copy is disabled.
   */
  commandNote: string | null = null;
  projectInfo: string | null = null;
  /** Why the project folder can't be used ("" when it can): `project_status`'s refusal. */
  projectProblem = "";
  /** Files picked under Artifacts that can't be used ("" when all can). */
  artifactsProblem = "";
  /** The core's pre-Create check (`agent_check`): errors block Create, notes do not. */
  check: CreateCheck = { errors: [], notes: [] };
  /** How many prefilled picks named entries the stores no longer have (removed, said under the picker). */
  droppedPicks = 0;
  /** Configured flag per picked `use_env` key. */
  envStatus: Record<string, boolean> = {};
  error: string | null = null;
  busy = false;
  allAgents = false;
  /** Every Secrets and Environment entry, for the picker (Secrets first). */
  envRows: PickRow[] = [];
  /** The Skills store (the Skills group's rows). */
  skills: SkillEntry[] = [];
  /** The MCP store (the MCP servers group's rows). */
  mcpServers: McpEntry[] = [];
  private envStore = "encrypted secret store";

  /** The project whose last sandbox's setup ticked the pickers (its folder name), or null. */
  setupFrom: string | null = null;
  /** A picker was ticked by hand (or prefilled): a project's saved setup no longer replaces it. */
  private picksTouched = false;
  private setupSeq = 0;

  /** Start with nothing: no project. */
  private startEmpty = false;
  /** The project that Empty sandbox put aside. */
  private lastProject: string | null = null;
  /** Project as was picked by hand (or prefilled): the folder's kind no longer picks it. */
  private modeTouched = false;
  /** vCPUs / memory typed in this sheet: an agent switch keeps them (untouched ones follow the agent). */
  private typed = new Set<"cpus" | "memory">();
  private commandSeq = 0;
  private projectSeq = 0;
  private checkSeq = 0;
  private checkTimer: ReturnType<typeof setTimeout> | null = null;
  private readonly onKey = (e: KeyboardEvent) => this.handleKey(e);

  static styles = newAgentStyles;

  /** How long the sheet waits for `agent_check` before Create goes ahead without it. */
  static checkTimeoutMs = 10_000;


  connectedCallback(): void {
    super.connectedCallback();
    window.addEventListener("keydown", this.onKey, true);
    window.addEventListener(MCP_CHANGED_EVENT, this.onMcpChanged);
    this.reset();
    if (this.catalog.length === 0) void this.loadCatalog();
    void this.loadStores();
    void this.loadSkills();
    void this.loadMcp();
    void this.loadFiles();
  }

  /** Read both stores for the picker (also after its dialog added an entry). */
  private async loadStores(): Promise<void> {
    try {
      const [secrets, env] = await Promise.all([storeList("secret"), storeList("env")]);
      const rows = rowsFromStores(secrets.entries, env.entries, this.req.picks);
      // A prefilled pick of an entry deleted since is not sent (said under the picker).
      const picks = knownPicks(rows, this.req.picks);
      this.droppedPicks += this.req.picks.picked.length - picks.picked.length;
      this.envRows = rowsFromStores(secrets.entries, env.entries, picks);
      this.envStore = secrets.store;
      if (picks.picked.length !== this.req.picks.picked.length || picks.excluded.length !== this.req.picks.excluded.length) this.set({ picks });
    } catch (err) {
      // The picker then lists nothing; creation still gives the defaults in Rust.
      console.warn(`nanosb: could not list the secrets and variables: ${toApiError(err).message}`);
    }
  }

  /** Read the Skills store for the Skills group (also after its Add skills sheet added some). */
  private async loadSkills(): Promise<void> {
    try {
      this.skills = await skillsList();
    } catch (err) {
      // The group then lists nothing; creation still gives the default skills in Rust.
      console.warn(`nanosb: could not list the skills: ${toApiError(err).message}`);
    }
  }

  /** The MCP store changed (a server's check came back, a sign-in turned on): read it again. */
  private readonly onMcpChanged = (e: Event): void => {
    if ((e as CustomEvent<McpChangedDetail>).detail.sandbox === null) void this.loadMcp();
  };

  /** After Create: one notification when MCP servers it uses still need the user (Connect, Add token). */
  private tellWhatMcpNeeds(req: NewAgentReq): void {
    if (!agentHasMcp(req.agent)) return;
    const used = effectiveMcpIds(this.mcpServers, req.mcp);
    const notice = connectNotice(req.name ?? `The new ${req.agent} sandbox`, this.mcpServers.filter((s) => used.has(s.id)));
    if (notice) notify(notice);
  }

  /** Read the MCP store for the MCP servers group (also after its Add servers sheet added some). */
  private async loadMcp(): Promise<void> {
    try {
      this.mcpServers = await mcpList();
    } catch (err) {
      // The group then lists nothing; creation still gives the default servers in Rust.
      console.warn(`nanosb: could not list the MCP servers: ${toApiError(err).message}`);
    }
  }

  /** The MCP servers group: the MCP picker, its picks sent as `mcp`. */
  private renderMcp() {
    const supported = agentHasMcp(this.req.agent);
    return html`<nsb-mcp-picker
      .servers=${this.mcpServers}
      .picks=${this.req.mcp}
      .note=${supported ? "" : NO_MCP_TEXT}
      ?disabled=${!supported}
      @change=${(e: CustomEvent<EntryPicks>) => {
        if (e.target !== e.currentTarget || !e.detail || !("picked" in e.detail)) return;
        this.picksTouched = true;
        this.set({ mcp: e.detail });
      }}
      @nsb-mcp-added=${() => void this.loadMcp()}
    ></nsb-mcp-picker>`;
  }

  /** The Artifacts group: files of the library, and files only for this sandbox, sent as `artifacts`. */
  private renderArtifacts() {
    return html`<nsb-artifact-picker
      .picks=${this.req.artifacts}
      .project=${this.req.project}
      .note=${this.req.headless_prompt === null ? "" : "A headless agent starts at once, so it may begin before its files are there."}
      @change=${(e: CustomEvent<ArtifactPicks>) => {
        if (e.target === e.currentTarget && e.detail && "files" in e.detail) this.set({ artifacts: e.detail });
      }}
      @problem=${(e: CustomEvent<string>) => (this.artifactsProblem = e.detail)}
    ></nsb-artifact-picker>`;
  }

  /** The Skills group: the skill picker (as the sandbox panel's), its picks sent as `skills`. */
  private renderSkills() {
    const supported = skillsSupported(this.req.agent);
    return html`<nsb-skill-picker
      .skills=${this.skills}
      .picks=${this.req.skills}
      .note=${supported ? "" : UNSUPPORTED_AGENT}
      ?disabled=${!supported}
      @change=${(e: CustomEvent<EntryPicks>) => {
        if (e.target !== e.currentTarget || !e.detail || !("picked" in e.detail)) return;
        this.picksTouched = true;
        this.set({ skills: e.detail });
      }}
      @nsb-skills-added=${() => void this.loadSkills()}
    ></nsb-skill-picker>`;
  }

  /**
   * Choose folder: the system folder picker; the chosen path fills Project
   * and gets the same checks as a typed one (git repo → Git repo, else Folder).
   */
  async chooseFolder(): Promise<void> {
    try {
      const picked = await openDialog({ directory: true, multiple: false, title: "Choose the project folder", defaultPath: this.req.project ?? undefined });
      if (typeof picked === "string") this.set({ project: picked });
    } catch (err) {
      this.error = `Could not open the folder picker: ${errorText(err)}`;
    }
  }

  /** Load .env file: kept as the sandbox's env file (read when it starts), once it can be read. */
  private async loadEnvFile(): Promise<void> {
    try {
      const path = await pickEnvFile("Load .env file");
      if (!path) return;
      await storeImportPreview(path);
      this.set({ env_file: path });
    } catch (err) {
      this.error = `Could not read the .env file: ${errorText(err)}`;
    }
  }

  private renderEnv() {
    return html`<nsb-entry-picker
      .rows=${this.envRows}
      .picks=${this.req.picks}
      .envFile=${this.req.env_file}
      .store=${this.envStore}
      @change=${(e: CustomEvent<EntryPicks>) => {
        // Only the picker's own change carries picks (a kit control's composed change does not).
        if (e.target !== e.currentTarget || !e.detail || !("picked" in e.detail)) return;
        this.picksTouched = true;
        this.set({ picks: e.detail });
      }}
      @nsb-store-saved=${() => void this.loadStores()}
      @nsb-env-load-file=${() => void this.loadEnvFile()}
      @nsb-env-file-clear=${() => this.set({ env_file: null })}
    ></nsb-entry-picker>`;
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    window.removeEventListener("keydown", this.onKey, true);
    window.removeEventListener(MCP_CHANGED_EVENT, this.onMcpChanged);
    if (this.checkTimer !== null) clearTimeout(this.checkTimer);
    this.checkTimer = null;
  }

  private async loadFiles(): Promise<void> {
    try {
      this.files = await runtimeFiles();
    } catch (err) {
      // Create still checks them in the core.
      console.info(`nanosb: runtime files not checked: ${toApiError(err).message}`);
    }
  }

  private async loadCatalog(): Promise<void> {
    try {
      this.catalog = await agentsCatalog();
      this.applyAgentDefaults();
    } catch (err) {
      this.error = `Could not load the agents: ${errorText(err)}`;
    }
  }

  /** Start from `initial`, then the saved defaults, then the agent's own. */
  reset(): void {
    this.startEmpty = this.initial.project === null;
    this.lastProject = null;
    const d = this.defaults;
    const saved = d?.agent && (this.catalog.length === 0 || this.catalog.some((a) => a.name === d.agent)) ? d.agent : null;
    const agent = this.initial.agent ?? saved ?? this.catalog[0]?.name ?? "claude";
    this.req = {
      ...emptyRequest(agent),
      // Settings → Sandboxes → Project "Ask": no project until one is chosen.
      project: d?.project === "ask" ? null : (this.recent[0]?.path ?? null),
      timeout_secs: d?.timeout_secs ?? null,
      permissions: d?.permissions ?? null,
      ...this.initial
    };
    this.modeTouched = this.initial.project_mode !== undefined;
    this.homeAnswer = this.req.home_volume === "off" ? "off" : "copy";
    this.typed.clear();
    this.resourcesOpen = false;
    // Headless sends no permission level; a prefilled one is the Interactive choice.
    this.interactivePermissions = this.req.permissions;
    if (this.req.headless_prompt !== null) this.req = { ...this.req, permissions: null };
    this.markChecking();
    // The saved timeout (seconds) in its best-fitting unit.
    const t = timeoutFromSecs(this.req.timeout_secs);
    this.timeoutText = t.text;
    this.timeoutUnit = t.unit;
    this.syncNumbers();
    this.applyAgentDefaults();
  }

  /** The vCPUs field shows the request's value, unless it was typed here (kept as typed). */
  private syncNumbers(): void {
    if (!this.typed.has("cpus")) this.cpusText = this.req.cpus === null ? "" : String(this.req.cpus);
  }

  /**
   * What is wrong with the form, as "Field: reason" (the validation table;
   * empty when Create can run). Never replaced by a default: Create stays
   * disabled until each field is fixed.
   */
  fieldErrors(): string[] {
    const r = this.req;
    const folder = r.project !== null && r.project_mode === "folder";
    const all: [string, string][] = [
      ["Model", problem(r.model ?? "", RULES.model)],
      ["Project", problem(r.project ?? "", RULES.project) || this.projectMissing()],
      ["Branch", folder ? "" : problem(r.branch ?? "", RULES.branch) || checkText(this.check.errors, "branch")],
      ["Prompt", r.headless_prompt === null ? "" : problem(r.headless_prompt, RULES.prompt)],
      ["Name", problem(r.name ?? "", RULES.name) || checkText(this.check.errors, "name")],
      ["vCPUs", problem(this.cpusText, RULES.cpus())],
      ["Memory", problem(this.memoryGb, RULES.memoryGb()) || (r.memory_mb === null ? "" : problem(String(r.memory_mb / 1024), RULES.memoryGb()))],
      ["Timeout", problem(this.timeoutText, RULES.timeoutIn(UNIT_SECS[this.timeoutUnit]))]
    ];
    return all.filter(([, m]) => m !== "").map(([f, m]) => `${f}: ${m}`);
  }

  /**
   * What else keeps Create off, each as Create would answer it: `--use-env`
   * keys the app can't find, a used secret with no stored value, and the
   * core's check (a name in use, the env file, the picks). Shown above
   * the buttons.
   */
  blockers(): string[] {
    const keys = this.req.use_env.filter((k) => this.envStatus[k] === false);
    // A branch or name in use shows under its own field.
    const core = this.check.errors.filter((m) => m.field !== "branch" && m.field !== "name").map((m) => m.message);
    return [missingKeysMessage(keys), missingSecretMessage(this.envRows, this.req.picks), this.artifactsProblem, ...core].filter((m) => m !== "");
  }

  /** Why the project folder can't be used (missing, the home folder, a clone, unreadable). */
  private projectMissing(): string {
    return this.req.project !== null ? this.projectProblem : "";
  }

  private option(): AgentOption | undefined {
    return this.catalog.find((a) => a.name === this.req.agent);
  }

  /**
   * Model, cpus and memory follow the chosen agent unless set explicitly:
   * prefilled, or typed in this sheet (a typed value is kept as typed).
   */
  private applyAgentDefaults(): void {
    const a = this.option();
    if (!a) {
      this.refresh();
      return;
    }
    const d = this.defaults;
    const before = this.req.model;
    this.req = {
      ...this.req,
      model: this.initial.model ?? (this.req.model && a.models.includes(this.req.model) ? this.req.model : (d?.models[a.name] ?? a.default_model)),
      cpus: this.typed.has("cpus") ? this.req.cpus : (this.initial.cpus ?? d?.cpus ?? a.cpus),
      memory_mb: this.typed.has("memory") ? this.req.memory_mb : (this.initial.memory_mb ?? d?.memory_mb ?? a.memory_mb)
    };
    // Another model needs other credentials: the last answer is stale.
    if (this.req.model !== before) this.markChecking();
    if (!this.typed.has("memory")) {
      // The request sends what the field shows: a value off the 0.5 GB step or
      // above this computer's RAM is adjusted, with a note under the field.
      const mem = normalizeMemory(this.req.memory_mb ?? a.memory_mb, hostLimits().memoryGb);
      this.req = { ...this.req, memory_mb: mem.mb };
      this.memoryGb = mem.text;
      this.memoryNote = mem.note;
    }
    this.syncNumbers();
    this.refresh();
  }

  /** Resources that opened by themselves stay open (latched before the render). */
  protected willUpdate(): void {
    if (!this.resourcesOpen && this.resourcesShown()) this.resourcesOpen = true;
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
    // A new project's kind picks Project as again, until it is picked by hand.
    if ("project_mode" in patch) this.modeTouched = true;
    else if ("project" in patch) this.modeTouched = false;
    // A new model or mode changes the credentials that apply: the last answer is stale.
    const modeChanged = "headless_prompt" in patch && (patch.headless_prompt === null) !== (this.req.headless_prompt === null);
    // And another project has another home.
    if ("model" in patch || "project" in patch || modeChanged) this.markChecking();
    if ("project" in patch) this.homeAnswer = "copy";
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
        // A Conflict here is the app's own sentence ("Can't be expressed as a single /add line: …").
        this.commandNote = e.code === "Conflict" ? e.message : `Preview unavailable: ${errorText(e)}`;
      });
    if (!patch || "project" in patch) {
      void this.loadProjectInfo();
      void this.loadSetup();
    }
    if (!patch || "use_env" in patch) void this.loadEnvStatus();
    this.scheduleCheck();
  }

  /** Ask `agent_check` once typing pauses (300 ms), not on every key. */
  private scheduleCheck(): void {
    if (this.checkTimer !== null) clearTimeout(this.checkTimer);
    this.checkTimer = setTimeout(() => {
      this.checkTimer = null;
      void this.loadCheck();
    }, CHECK_DELAY_MS);
  }

  /**
   * The last `agent_check` answer no longer fits (another agent, model,
   * project or mode): drop it, so the Credentials row says Checking… and Create waits
   * instead of showing the previous answer; an answer still on its way is
   * ignored.
   */
  private markChecking(): void {
    this.checkSeq++;
    this.checking = true;
    this.check = { errors: [], notes: [] };
  }

  /** The core's pre-Create check of the request as it is now (`agent_check`). */
  private async loadCheck(): Promise<void> {
    const seq = ++this.checkSeq;
    let timer: ReturnType<typeof setTimeout> | undefined;
    // A check that never answers must not keep Create off: give up after a
    // while (the row then says it is checked again on Create).
    const late = new Promise<CreateCheck>((resolve) => {
      timer = setTimeout(() => resolve({ errors: [], notes: [] }), NsbNewAgent.checkTimeoutMs);
    });
    try {
      const check = await Promise.race([agentCheck(this.req), late]);
      clearTimeout(timer);
      if (seq === this.checkSeq) {
        this.check = check;
        this.checking = false;
        this.syncHome();
      }
    } catch (err) {
      clearTimeout(timer);
      // Create checks the same in the core.
      if (seq === this.checkSeq) {
        this.check = { errors: [], notes: [] };
        this.checking = false;
        this.syncHome();
      }
      console.warn(`nanosb: agent_check failed: ${toApiError(err).message}`);
    }
  }

  /** The request says what the sheet shows: the answer while the home is in use, else nothing special. */
  private syncHome(): void {
    const home_volume = this.check.home?.in_use ? this.homeAnswer : "auto";
    if (home_volume !== this.req.home_volume) this.req = { ...this.req, home_volume };
  }

  private setHome(answer: HomeAnswer): void {
    this.homeAnswer = answer;
    this.syncHome();
  }

  /** The project's home: a question while another sandbox uses it, else at most one line. */
  private renderHome() {
    const home = this.check.home;
    const kept = homeKept(home);
    if (!this.req.project || !home) return nothing;
    if (!home.in_use) return html`<p class="help home">${kept}</p>`;
    const by = home.by;
    return html`<p class="help home-used" role="note">
        <span>${homeInUse(projectName(this.req.project), by)}</span>
        ${by && home.has_pane ? html`<nsb-button size="sm" variant="outline" @click=${() => this.openInstead(by)}>Open ${by}</nsb-button>` : nothing}
      </p>
      ${this.lab("Home", "home")}
      <nsb-segmented
        id="home"
        label="Home"
        .options=${HOME_ANSWERS}
        .value=${this.homeAnswer}
        @change=${(e: Event) => this.setHome(eventValue(e) === "off" ? "off" : "copy")}
      ></nsb-segmented>
      <p class="help">${homeAnswerHelp(this.homeAnswer)}</p>`;
  }

  /** Open the sandbox that uses the home, and create nothing. */
  private openInstead(sandbox: string): void {
    this.dispatchEvent(new CustomEvent<string>("nsb-open-pane", { detail: sandbox, bubbles: true, composed: true }));
  }

  /**
   * Tick the Skills, MCP servers and Secrets & variables pickers as the
   * project's last sandbox had them (`project_setup_get`), until one is
   * ticked by hand; a project with none goes back to the store defaults.
   */
  private async loadSetup(): Promise<void> {
    const seq = ++this.setupSeq;
    const i = this.initial;
    if (this.picksTouched || i.skills !== undefined || i.mcp !== undefined || i.picks !== undefined) return;
    const project = this.req.project;
    let setup: ProjectSetup | null = null;
    try {
      setup = project ? await projectSetupGet(project) : null;
    } catch (err) {
      console.warn(`nanosb: could not read the project's setup: ${toApiError(err).message}`);
    }
    if (seq !== this.setupSeq || this.picksTouched) return;
    if (setup) {
      const picks = this.envRows.length > 0 ? knownPicks(this.envRows, setup.picks) : setup.picks;
      this.setupFrom = projectName(project ?? "");
      this.set({ skills: setup.skills, mcp: setup.mcp, picks });
    } else if (this.setupFrom !== null) {
      this.setupFrom = null;
      const none = { picked: [], excluded: [] };
      this.set({ skills: none, mcp: none, picks: none });
    }
  }

  private async loadProjectInfo(): Promise<void> {
    const seq = ++this.projectSeq;
    const project = this.req.project;
    if (!project) {
      this.projectInfo = null;
      this.projectProblem = "";
      return;
    }
    try {
      const info = await projectStatus(project);
      if (seq === this.projectSeq) {
        this.projectInfo = info;
        this.projectProblem = "";
        this.followProject();
      }
    } catch (err) {
      if (seq !== this.projectSeq) return;
      const e = toApiError(err);
      this.projectInfo = e.code === "NotFound" ? "not found" : null;
      // NotFound: no folder; Conflict: the home folder, a sandbox's clone, unreadable.
      this.projectProblem = e.code === "NotFound" ? "No folder at this path" : e.code === "Conflict" ? e.message : "";
      // Unknown folder: Project as goes back to its default (Folder), not
      // the previous project's choice.
      if (!this.modeTouched && this.req.project_mode !== "folder") {
        this.req = { ...this.req, project_mode: "folder" };
        this.refresh({ project_mode: "folder" });
      }
    }
  }

  /**
   * Project as follows the folder: Folder when it is not a git repository
   * (Git repo is off then), else Git repo unless picked by hand.
   */
  private followProject(): void {
    const git = projectIsGit(this.projectInfo);
    if (git === null) return;
    const mode = git === false ? "folder" : this.modeTouched ? this.req.project_mode : "git";
    if (mode === this.req.project_mode) return;
    this.req = { ...this.req, project_mode: mode };
    this.refresh({ project_mode: mode });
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
    this.markChecking();
    this.req = { ...this.req, agent: name, model: null };
    this.initial = { ...this.initial, model: undefined, cpus: undefined, memory_mb: undefined };
    this.error = null;
    this.applyAgentDefaults();
  }

  private handleKey(e: KeyboardEvent): void {
    // Esc in an open suggestion list or select closes that list (the control handles it), not the sheet.
    const listOpen = e.composedPath().some((n) => (n instanceof NsbCombobox || n instanceof NsbSelect) && n.expanded);
    if (e.key === "Escape" && listOpen) return;
    // A dialog opened from the sheet (Add variable) handles its own keys.
    if (e.composedPath().some((n) => n instanceof Element && n.localName === "nsb-dialog")) return;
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

  /**
   * A number field's text: kept as typed; the request takes it only when it
   * passes its rule (else the field shows why and Create is disabled).
   */
  private setNumber(which: "cpus" | "memory" | "timeout", text: string): void {
    this.resourcesOpen = true;
    if (which === "cpus") {
      this.cpusText = text;
      this.typed.add("cpus");
      if (problem(text, RULES.cpus()) === "") this.set({ cpus: numberOrNull(text) });
    } else if (which === "memory") {
      this.memoryGb = text;
      this.memoryNote = "";
      this.typed.add("memory");
      if (problem(text, RULES.memoryGb()) === "") this.set({ memory_mb: text.trim() === "" ? null : gbToMb(text) });
    } else {
      this.timeoutText = text;
      this.setTimeoutSecs();
    }
  }

  /** The size the fields show (a number that breaks its rule belongs to none). */
  private size(): string {
    const broken = problem(this.cpusText, RULES.cpus()) !== "" || problem(this.memoryGb, RULES.memoryGb()) !== "";
    return this.customSize || broken ? CUSTOM : sizeName(this.req.cpus, this.req.memory_mb);
  }

  /** A named size fills in both numbers; Custom opens their fields with what they hold. */
  private setSize(name: string): void {
    const size = SIZES.find((s) => s.name === name);
    this.customSize = size === undefined;
    if (size) {
      this.typed.add("cpus").add("memory");
      this.cpusText = String(size.cpus);
      this.memoryGb = mbToGb(size.memory_mb);
      this.memoryNote = "";
      this.set({ cpus: size.cpus, memory_mb: size.memory_mb });
    } else {
      this.resourcesOpen = true;
      this.requestUpdate();
    }
  }

  /** The request's timeout in seconds, once the field passes its rule in its unit. */
  private setTimeoutSecs(): void {
    if (problem(this.timeoutText, RULES.timeoutIn(UNIT_SECS[this.timeoutUnit])) === "") this.set({ timeout_secs: timeoutToSecs(this.timeoutText, this.timeoutUnit) });
  }

  /**
   * Another unit: the same time when it converts exactly (90 seconds → 1.5
   * minutes), else the number is kept and the unit is what changes.
   */
  private setTimeoutUnit(unit: string): void {
    if (unit !== "seconds" && unit !== "minutes" && unit !== "hours") return;
    const same = problem(this.timeoutText, RULES.timeoutIn(UNIT_SECS[this.timeoutUnit])) === "" ? convertTimeout(this.timeoutText, this.timeoutUnit, unit) : null;
    if (same !== null) this.timeoutText = same;
    this.timeoutUnit = unit;
    this.setTimeoutSecs();
  }

  /**
   * Mode: Headless sends no permission level (the runtime allows everything
   * there; the `/add` line has no --permissions) and keeps the Interactive
   * choice, which comes back with Interactive.
   */
  private setMode(headless: boolean): void {
    const r = this.req;
    if (headless === (r.headless_prompt !== null)) return;
    if (headless) {
      this.interactivePermissions = r.permissions;
      this.set({ headless_prompt: "", permissions: null });
    } else {
      this.set({ headless_prompt: null, permissions: this.interactivePermissions });
    }
  }

  /**
   * Hand the form to the shell (`nsb-keep-sheet`) for the next New sandbox:
   * in Headless with the Interactive permission choice, which the reopened
   * sheet keeps aside again.
   */
  keepForSettings(): void {
    const headless = this.req.headless_prompt !== null;
    const detail: NewAgentReq = { ...this.req, permissions: headless ? this.interactivePermissions : this.req.permissions };
    this.dispatchEvent(new CustomEvent<NewAgentReq>("nsb-keep-sheet", { detail, bubbles: true, composed: true }));
  }

  /** Open Provider keys: Settings replaces the sheet, so its form is kept for the next New sandbox. */
  private openProviderKeys(): void {
    this.keepForSettings();
    openSettings("keys");
  }

  /** Create the agent; on success the sheet's owner closes it. */
  async submit(): Promise<void> {
    if (this.busy || this.checking || filesBlock(this.files, this.req.headless_prompt === null) !== null) return;
    if (this.fieldErrors().length > 0 || this.blockers().length > 0) {
      // Show each field's reason (also the ones not left yet).
      this.renderRoot.querySelectorAll<NsbTextField | NsbCombobox>("nsb-text-field, nsb-combobox").forEach((f) => f.reportValidity());
      return;
    }
    this.busy = true;
    this.error = null;
    try {
      const req = this.req;
      const paneId = await agentCreate(req);
      // Never waits for a server's check: what is known now.
      this.tellWhatMcpNeeds(req);
      this.dispatchEvent(new CustomEvent<CreatedDetail>("nsb-created", { detail: { paneId }, bubbles: true, composed: true }));
    } catch (err) {
      this.error = errorText(err);
    } finally {
      this.busy = false;
    }
  }

  private async copyCommand(): Promise<void> {
    try {
      await navigator.clipboard.writeText(this.command);
    } catch (err) {
      this.error = `Could not copy: ${errorText(err)}`;
    }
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
          <nsb-agent-icon agent=${a.name}></nsb-agent-icon><b>${a.label}</b><span>${agentSubtitle(a)}</span>
        </button>`
      )}
    </div>`;
  }

  /**
   * Credentials: what Rust resolved for the agent, its model and the mode
   * (`agent_check`'s `credentials`, {@link credentialState}); Create's
   * refusal is also listed above the buttons in its own words.
   */
  private renderCredentials() {
    const state = credentialState(this.check.credentials, this.checking);
    const open = html`<nsb-button size="sm" variant="outline" @click=${() => this.openProviderKeys()}>Open Provider keys</nsb-button>`;
    const muted = (text: string) => html`<div class="creds"><span class="muted">${text}</span></div>`;
    switch (state.kind) {
      case "checking":
        return muted("Checking…");
      case "unknown":
        return muted("Checked again when you create the sandbox.");
      case "none":
        return muted("This agent needs no provider key with this model.");
      case "sign-in":
        return muted("No key set. You sign in, or set a key, inside the terminal.");
      case "found":
        return html`<div class="creds">
          ${state.keys.map((k) => html`<span class="uses">Uses <nsb-chip>${k.key}${barIcon("dot", "i sm")}</nsb-chip> <span class="muted">${k.source ? SOURCE_TEXT[k.source] : ""}</span></span>`)}
        </div>`;
      case "missing":
        return html`<div class="creds missing">
          <span class="needs">Needs one of: ${state.keys.join(", ")}${state.store ? html`<br />The secret store can't be read: ${state.store}.` : nothing}</span>${open}
        </div>`;
      case "store":
        return html`<div class="creds missing">
          <span class="needs">The secret store can't be read: ${state.problem}. Saved keys show as missing until it is fixed or reset.</span>${open}
        </div>`;
    }
  }

  /** A grid label: clicking it focuses its control (the control is named by its own `label`). */
  private lab(text: string, id: string) {
    return html`<label @click=${() => this.renderRoot.querySelector<HTMLElement>(`#${id}`)?.focus()}>${text}</label>`;
  }

  /** Project as: Git repo | Folder (Git repo off, with a tooltip, for a folder with no git repository). */
  private renderProjectMode() {
    const git = projectIsGit(this.projectInfo);
    const seg = html`<nsb-segmented
      id="project-mode"
      label="Project as"
      .options=${projectModes(git)}
      .value=${this.req.project_mode}
      @change=${(e: Event) => this.set({ project_mode: (e as CustomEvent<ValueDetail>).detail.value === "folder" ? "folder" : "git" })}
    ></nsb-segmented>`;
    return html`${this.lab("Project as", "project-mode")}
      ${git === false ? html`<nsb-tooltip text="Not a git repository">${seg}</nsb-tooltip>` : seg}
      ${this.req.project_mode === "folder" ? html`<p class="help">${FOLDER_HELP}</p>` : nothing}`;
  }

  /**
   * The Resources group's fields are shown after Edit, or by themselves when
   * a value breaks its rule, has a note, or differs from the defaults (the
   * saved Settings → Sandboxes values, else the agent's own). A size with a
   * name shows in the Size choice, so it opens nothing.
   */
  resourcesShown(): boolean {
    if (this.resourcesOpen) return true;
    if (this.fieldErrors().some((e) => /^(vCPUs|Memory|Timeout): /.test(e))) return true;
    if (this.memoryNote !== "" || this.check.notes.some((m) => m.field === "cpus" || m.field === "memory")) return true;
    const a = this.option();
    const d = this.defaults;
    if (!a) return false;
    const memory = normalizeMemory(d?.memory_mb ?? a.memory_mb, hostLimits().memoryGb).mb;
    const custom = this.size() === CUSTOM && (this.req.cpus !== (d?.cpus ?? a.cpus) || this.req.memory_mb !== memory);
    return custom || this.req.timeout_secs !== (d?.timeout_secs ?? null);
  }

  /** A titled group of the form (`aria-labelledby` its title). Skills and MCP servers have none: their picker's own heading, with its Add button, is the title. */
  private group(key: string, title: string, body: unknown) {
    return html`<section class="grp ${key}" aria-labelledby="sec-${key}"><h4 id="sec-${key}">${title}</h4>${body}</section>`;
  }

  /** Agent: the cards, then Model. */
  private renderAgentGroup() {
    const r = this.req;
    const models = (this.option()?.models ?? []).map((m) => ({ value: m }));
    return this.group(
      "agent",
      "Agent",
      html`${this.renderAgents()}
        <div class="form">
          ${this.lab("Model", "model")}
          <nsb-combobox
            id="model"
            mono
            label="Model"
            placeholder="agent default"
            ${fieldRules(RULES.model)}
            help=${modelNote(r.model ?? "", this.option()?.models ?? [])}
            .options=${models}
            .value=${r.model ?? ""}
            @change=${(e: Event) => this.set({ model: optional(eventValue(e)) })}></nsb-combobox>
        </div>`
    );
  }

  /** Empty sandbox: no project and no branch; Project brings the folder back. */
  private setStart(empty: boolean): void {
    if (empty === this.startEmpty) return;
    this.startEmpty = empty;
    if (empty) this.lastProject = this.req.project;
    this.set(empty ? { project: null, branch: null } : { project: this.lastProject });
  }

  /** Project: from a project or empty; the folder (Choose folder), Project as, Branch (Git repo). */
  private renderProjectGroup() {
    const r = this.req;
    const folder = r.project !== null && r.project_mode === "folder";
    const start = html`${this.lab("Start with", "start")}
        <nsb-segmented id="start" label="Start with" .options=${STARTS} .value=${this.startEmpty ? "empty" : "project"} @change=${(e: Event) => this.setStart(eventValue(e) === "empty")}></nsb-segmented>`;
    if (this.startEmpty) return this.group("project", "Project", html`<div class="form">${start}<p class="help empty">${EMPTY_HELP}</p></div>`);
    return this.group(
      "project",
      "Project",
      html`<div class="form">
        ${start} ${this.lab("Project", "project")}
        <div class="pick">
          <nsb-combobox
            id="project"
            mono
            label="Project"
            placeholder="no project"
            ${fieldRules(RULES.project)}
            .error=${this.projectMissing()}
            .options=${this.recent.map((p) => ({ value: p.path }))}
            .value=${r.project ?? ""}
            @change=${(e: Event) => this.set({ project: optional(eventValue(e)) })}
            >${this.projectInfo ? html`<span slot="suffix" class="info">(${this.projectInfo})</span>` : nothing}</nsb-combobox
          >
          <nsb-button title="Choose the project folder with the system folder picker" @click=${() => void this.chooseFolder()}>Choose folder</nsb-button>
        </div>
        ${this.setupFrom ? html`<p class="help setup">${setupHelp(this.setupFrom)}</p>` : nothing}
        ${this.renderHome()} ${r.project ? this.renderProjectMode() : nothing}
        ${folder
          ? nothing
          : html`${this.lab("Branch", "branch")}
              <nsb-text-field
                id="branch"
                label="Branch"
                placeholder=${BRANCH_PLACEHOLDER}
                ${fieldRules(RULES.branch)}
                .error=${checkText(this.check.errors, "branch")}
                help=${checkText(this.check.notes, "branch")}
                .value=${r.branch ?? ""}
                @change=${(e: Event) => this.set({ branch: optional(eventValue(e)) })}
              ></nsb-text-field>`}
      </div>`
    );
  }

  /** Run: Mode (the Prompt in Headless), Name, Permissions. */
  private renderRunGroup() {
    const r = this.req;
    const headless = r.headless_prompt !== null;
    return this.group(
      "run",
      "Run",
      html`<div class="form">
        ${this.lab("Mode", "mode")}
        <nsb-segmented
          id="mode"
          label="Mode"
          .options=${MODES}
          .value=${headless ? "headless" : "interactive"}
          @change=${(e: Event) => this.setMode(eventValue(e) === "headless")}
        ></nsb-segmented>
        ${headless
          ? html`<p class="help headless">${HEADLESS_HELP}</p>
              ${this.lab("Prompt", "prompt")}
              <nsb-text-field
                id="prompt"
                multiline
                label="Prompt"
                placeholder="the task for the agent"
                ${fieldRules(RULES.prompt)}
                .value=${r.headless_prompt ?? ""}
                @change=${(e: Event) => this.set({ headless_prompt: eventValue(e) })}
              ></nsb-text-field>`
          : nothing}
        ${this.lab("Name", "name")}
        <nsb-text-field
          id="name"
          mono
          label="Name"
          placeholder=${namePlaceholder(r.agent)}
          ${fieldRules(RULES.name)}
          .error=${checkText(this.check.errors, "name")}
          .value=${r.name ?? ""}
          @input=${(e: Event) => this.set({ name: optional(eventValue(e)) })}
        ></nsb-text-field>
        ${this.lab("Permissions", "permissions")}
        <nsb-select
          id="permissions"
          label="Permissions"
          .options=${permissionOptions()}
          help=${permissionHelp(r.permissions, headless)}
          ?disabled=${headless}
          .value=${headless ? "allow-all" : (r.permissions ?? "default")}
          @change=${(e: Event) => this.set({ permissions: eventValue(e) === "default" ? null : eventValue(e) })}
        ></nsb-select>
      </div>`
    );
  }

  /**
   * Resources: Size (Small, Standard, Large, Custom), then one line
   * ("2 vCPU · 4 GB · no timeout") with Edit, or the
   * fields (each with its label). The fields stay in the page while closed
   * (hidden, out of the Tab order), so a typed value is kept.
   */
  private renderResourcesGroup() {
    const shown = this.resourcesShown();
    const open = async () => {
      this.resourcesOpen = true;
      await this.updateComplete;
      this.renderRoot.querySelector<HTMLElement>("#cpus")?.focus();
    };
    return this.group(
      "resources",
      "Resources",
      html`<div class="form size">
          ${this.lab("Size", "size")}
          <nsb-segmented
            id="size"
            label="Size"
            .options=${sizeOptions(hostLimits())}
            .value=${live(this.size())}
            @change=${(e: Event) => this.setSize(eventValue(e))}
          ></nsb-segmented>
        </div>
        ${shown
          ? nothing
          : html`<div class="rsum">
              <span>${resourcesSummary(this.cpusText, this.memoryGb, this.timeoutText, this.timeoutUnit)}</span>
              <nsb-button size="sm" variant="outline" label="Edit resources" @click=${() => void open()}>Edit</nsb-button>
            </div>`}
        <div class="form res-fields" ?hidden=${!shown}>
          ${this.lab("vCPUs", "cpus")}
          <nsb-text-field
            id="cpus"
            type="number"
            label="vCPUs"
            ${fieldRules(RULES.cpus())}
            help=${checkText(this.check.notes, "cpus")}
            .value=${live(this.cpusText)}
            @input=${(e: Event) => this.setNumber("cpus", eventValue(e))}
            ><span slot="suffix">vCPU</span></nsb-text-field
          >
          ${this.lab("Memory", "memory")}
          <nsb-text-field
            id="memory"
            type="number"
            label="Memory (GB)"
            ${fieldRules(RULES.memoryGb())}
            help=${this.memoryNote || checkText(this.check.notes, "memory")}
            .value=${live(this.memoryGb)}
            @input=${(e: Event) => this.setNumber("memory", eventValue(e))}
            ><span slot="suffix">GB</span></nsb-text-field
          >
          ${this.lab("Timeout", "timeout")}
          <div class="unit">
            <nsb-text-field
              id="timeout"
              type="number"
              label="Timeout"
              placeholder="No timeout"
              ${fieldRules(RULES.timeoutIn(UNIT_SECS[this.timeoutUnit]))}
              .value=${live(this.timeoutText)}
              @input=${(e: Event) => this.setNumber("timeout", eventValue(e))}
            ></nsb-text-field>
            <nsb-select id="timeout-unit" label="Timeout unit" .options=${timeoutUnits()} .value=${this.timeoutUnit} @change=${(e: Event) => this.setTimeoutUnit(eventValue(e))}></nsb-select>
          </div>
        </div>`
    );
  }

  /**
   * Every group of the form, top to bottom (the Tab order follows). The text
   * fields that commit on `change` bind their value plainly, not with
   * `live()`: a render while one is being typed in (an `agent_check` answer
   * arriving) must not put the last committed value back over the typing.
   */
  private renderForm() {
    return html`${this.renderAgentGroup()} ${this.renderProjectGroup()} ${this.renderRunGroup()} ${this.renderResourcesGroup()}
    ${this.group("credentials", "Credentials", this.renderCredentials())}
    ${this.group(
      "env",
      "Secrets & variables",
      html`${this.renderEnv()}${this.droppedPicks > 0 ? html`<p class="help dropped" role="note">${droppedPicksNote(this.droppedPicks)}</p>` : nothing}`
    )}
    <section class="grp skills">${this.renderSkills()}</section>
    <section class="grp mcp">${this.renderMcp()}</section>
    <section class="grp artifacts">${this.renderArtifacts()}</section>`;
  }

  render() {
    const chosen = this.option() !== undefined;
    const invalid = [...this.fieldErrors(), ...this.blockers()];
    const blockers = this.blockers();
    // A missing runtime file: the sandbox could not start, so Create waits (the reason above the buttons).
    const blocked = filesBlock(this.files, this.req.headless_prompt === null);
    // What the /add line can't say (it stays copyable: the rest is the same request).
    const leftOut = addLineNote(addLineLeavesOut(this.req, this.option()));
    return html`<div role="dialog" aria-modal="true" aria-labelledby="new-title">
      <header>
        <h3 id="new-title">New sandbox</h3>
        ${this.catalog.length > 4
          ? html`<button class="more" @click=${() => (this.allAgents = !this.allAgents)}>${this.allAgents ? html`Fewer agents${barIcon("chevUp", "i chev")}` : html`All agents (${this.catalog.length})${barIcon("chev", "i chev")}`}</button>`
          : nothing}
        <nsb-icon-button label="Close" title="Close (Esc)" @click=${() => this.close()}>${barIcon("x")}</nsb-icon-button>
      </header>
      <div class="body">${this.renderForm()}</div>
      ${this.commandNote === null
        ? html`<div class="cmdline"><code>$ ${this.command.split(" ").map((t) => html`<span class="tok">${t}</span> `)}</code><button @click=${() => void this.copyCommand()}>${barIcon("copy", "i sm")}copy</button>${leftOut ? html`<p class="left-out">${leftOut}</p>` : nothing}</div>`
        : html`<div class="cmdline note" role="note">${this.commandNote} <button disabled title="Nothing to copy">${barIcon("copy", "i sm")}copy</button></div>`}
      ${this.error ? html`<div class="error" role="alert">${this.error}</div>` : nothing}
      ${blocked && !this.error ? html`<div class="error files" role="alert">${blocked}</div>` : nothing}
      ${blockers.length > 0 && !this.error ? html`<div class="error blockers" role="alert">${blockers.map((m) => html`<p>${m}</p>`)}</div>` : nothing}
      <footer>
        <button class="btn" @click=${() => this.close()}>Cancel</button>
        <button class="btn primary" ?disabled=${this.busy || !chosen || invalid.length > 0 || blocked !== null || this.checking} title=${invalid[0] ?? blocked ?? (this.checking ? "Checking…" : nothing)} @click=${() => void this.submit()}>
          ${this.busy ? "Creating…" : "Create"}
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
