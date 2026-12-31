import { LitElement, html, nothing } from "lit";
import { errorText, openSettings } from "../errors";
import { live } from "lit/directives/live.js";
import { repeat } from "lit/directives/repeat.js";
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
import type { CopyProgress } from "../ipc/bindings/CopyProgress";
import type { SavedProject } from "../ipc/bindings/SavedProject";
import type { Sources } from "../ipc/bindings/Sources";
import type { ProjectEntry } from "../ipc/bindings/ProjectEntry";
import type { SandboxRow } from "../ipc/bindings/SandboxRow";
import "./nsb-project-dialog";
import { NsbSourceList, type RepositoryChip, type SourceTick } from "./nsb-source-list";
import { type Choice, NO_CHOICE, type Source, type SourceKind, type Starts, add, choiceFrom, choiceOf, drop, helpOf, requestOf, startsOf, tick, ticked } from "../launch-sources";
import type { SandboxDefaults } from "../ipc/bindings/SandboxDefaults";
import { agentAddCommand, agentCheck, agentCreate, agentsCatalog, envKeys, projectCopy, projectCopyCancel, projectSetupGet, runtimeFiles, toApiError } from "../ipc/client";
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
  INTERACTIVE_HELP,
  NON_INTERACTIVE_HELP,
  type TimeoutUnit,
  UNIT_SECS,
  addLineLeavesOut,
  addLineNote,
  agentSubtitle,
  checkText,
  convertTimeout,
  droppedPicksNote,
  folderHelp,
  emptyRequest,
  knownPicks,
  missingKeysMessage,
  missingSecretMessage,
  namePlaceholder,
  optional,
  permissionHelp,
  permissionOptions,
  setupHelp,
  NEW_PROJECT,
  WORKS_WITH,
  projectOptions,
  workingIn,
  timeoutFromSecs,
  timeoutToSecs,
  timeoutUnits,
  visibleAgents
} from "../new-agent";
import { isHere, projectAt } from "../projects";
import { RepositoryLooks, lookAt, repositoryLook } from "../repository-looks";
import { DEFAULT_SIZE, SIZES, sizeHelp, sizeName, sizeOptions } from "../sizes";
import { RULES, fieldRules, hostLimits, modelNote, normalizeMemory, problem } from "../validation";

/** Each copy's number, for Cancel (apart from the ones of other lists). */
let copies = 1_000_000;

/** How long the sheet waits after a change before `agent_check`. */
const CHECK_DELAY_MS = 300;

/** The Mode segments. */
const MODES = [
  { value: "interactive", label: "Interactive" },
  { value: "headless", label: "Non-interactive" }
];

/** A kit control's `change` / `input` value. */
const eventValue = (e: Event) => (e as CustomEvent<ValueDetail>).detail.value;

/** Detail of `nsb-created`: the new (loading) pane. */
export interface CreatedDetail {
  paneId: number;
}

/** Shown when the numbers a sandbox would get are more than this computer has. */
const TOO_BIG = "This computer is too small for this size. Pick a smaller one.";

/**
 * The Launch an agent sheet: `/add` as a form, with the fields of the web app's
 * launch form in its order and words, and what only this computer has beside them.
 * Project (one of the known ones, or none) / works with (the folders or the Git repositories
 * it starts with, ticked from the project's or added only for this sandbox) / name / agent / model /
 * mode / task / permissions / size / time / what it gets, then the `/add …` line where
 * there is one, and Launch. The fields scroll inside the sheet; the header, the
 * `/add` line and the buttons stay in view.
 * A provider key that is missing is said above the buttons, with the way to
 * Settings → Provider keys. Secrets & variables is the sandbox picker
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
 * `nsb-keep-sheet` (detail: the form, while Settings is open) and `nsb-project-added` (a project was made).
 */
export class NsbNewAgent extends LitElement {
  static properties = {
    catalog: { attribute: false },
    initial: { attribute: false },
    defaults: { attribute: false },
    req: { state: true },
    memoryNote: { state: true },
    timeoutText: { state: true },
    timeoutUnit: { state: true },
    checking: { state: true },
    command: { state: true },
    commandNote: { state: true },
    choice: { state: true },
    starts: { state: true },
    copying: { state: true },
    copyProgress: { state: true },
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
    sandboxes: { attribute: false },
    projects: { attribute: false },
    addingProject: { state: true }
  };

  /** The sandboxes there are: who else works in the folder. */
  sandboxes: SandboxRow[] = [];
  /** The known projects; null while they are read. */
  projects: ProjectEntry[] | null = null;
  /** The New project dialog is open. */
  addingProject = false;

  /** The runtime files sandboxes need that are missing (`runtime_files`): Create waits for them. */
  files: RuntimeFiles | null = null;

  /** Agents to offer; loaded on connect when not given. */
  catalog: AgentOption[] = [];
  /** Prefill (e.g. a project picked from Recent projects). */
  initial: Partial<NewAgentReq> = {};
  /**
   * Settings → Sandboxes: used for anything `initial` leaves out.
   * Changing a field in the sheet never changes them.
   */
  defaults: SandboxDefaults | null = null;

  req: NewAgentReq = emptyRequest("claude");
  /** Why the memory sent differs from the saved value ("" when it does not): shown under Size. */
  memoryNote = "";
  /** The timeout field's text (the request takes it once valid). */
  timeoutText = "";
  /** The timeout field's unit (the request takes seconds). */
  timeoutUnit: TimeoutUnit = "minutes";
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
  /** The project, and what the sandbox starts with: the request's `sources` ({@link requestOf}). */
  choice: Choice = NO_CHOICE;
  /** The choice was changed by hand (or prefilled): what the project's last sandbox had no longer replaces it. */
  private choiceTouched = false;
  /** The repository that is being copied to this computer first: its number and name. */
  copying: { id: number; name: string } | null = null;
  copyProgress: CopyProgress | null = null;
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

  /** A size was picked in this sheet: an agent switch keeps it. */
  private sizePicked = false;
  private commandSeq = 0;
  private checkSeq = 0;
  private checkTimer: ReturnType<typeof setTimeout> | null = null;
  private readonly onKey = (e: KeyboardEvent) => this.handleKey(e);

  protected readonly looks = new RepositoryLooks(this);
  /** The branches that were chosen to start from. */
  private starts: Starts = {};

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
      .project=${this.choice.project}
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
    const d = this.defaults;
    const saved = d?.agent && (this.catalog.length === 0 || this.catalog.some((a) => a.name === d.agent)) ? d.agent : null;
    const agent = this.initial.agent ?? saved ?? this.catalog[0]?.name ?? "claude";
    this.req = {
      ...emptyRequest(agent),
      timeout_secs: d?.timeout_secs ?? null,
      permissions: d?.permissions ?? null,
      ...this.initial
    };
    this.choice = choiceFrom(this.initial, this.projects ?? []);
    this.choiceTouched = this.initial.sources != null;
    this.starts = startsOf(this.initial.sources);
    this.req = { ...this.req, ...requestOf(this.choice, this.startsNow()) };
    this.sizePicked = false;
    // Headless sends no permission level; a prefilled one is the Interactive choice.
    this.interactivePermissions = this.req.permissions;
    if (this.req.headless_prompt !== null) this.req = { ...this.req, permissions: null };
    this.markChecking();
    // The saved timeout (seconds) in its best-fitting unit.
    const t = timeoutFromSecs(this.req.timeout_secs);
    this.timeoutText = t.text;
    this.timeoutUnit = t.unit;
    this.applyAgentDefaults();
  }

  /**
   * What is wrong with the form, as "Field: reason" (the validation table;
   * empty when Create can run). Never replaced by a default: Create stays
   * disabled until each field is fixed.
   */
  fieldErrors(): string[] {
    const r = this.req;
    const all: [string, string][] = [
      ["Model", problem(r.model ?? "", RULES.model)],
      ["Branch", r.project_mode === "folder" ? "" : problem(r.branch ?? "", RULES.branch) || checkText(this.check.errors, "branch")],
      ["Prompt", r.headless_prompt === null ? "" : problem(r.headless_prompt, RULES.prompt)],
      ["Name", problem(r.name ?? "", RULES.name) || checkText(this.check.errors, "name")],
      ["Size", this.tooBig() ? TOO_BIG : ""],
      ["Lands after", problem(this.timeoutText, RULES.timeoutIn(UNIT_SECS[this.timeoutUnit]))]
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
    const wrong = this.wrongRepositories().length;
    const repositories = wrong === 0 ? "" : wrong === 1 ? "One repository can't be used yet." : `${wrong} repositories can't be used yet.`;
    return [missingKeysMessage(keys), missingSecretMessage(this.envRows, this.req.picks), this.artifactsProblem, repositories, ...core].filter((m) => m !== "");
  }

  /** The ticked repositories that can't be copied. One with a copy on this computer starts from that. */
  private wrongRepositories(): Source[] {
    if (this.choice.kind !== "repositories") return [];
    return ticked(this.choice).filter((s) => (s.copy === null || isHere(s.value)) && !!repositoryLook(s.value)?.problem);
  }

  private option(): AgentOption | undefined {
    return this.catalog.find((a) => a.name === this.req.agent);
  }

  /**
   * The model follows the chosen agent unless it is prefilled. The size is the
   * one picked in this sheet, else prefilled or saved numbers, else
   * {@link DEFAULT_SIZE}: no agent has a size of its own here.
   */
  private applyAgentDefaults(): void {
    const a = this.option();
    if (!a) {
      this.refresh();
      return;
    }
    const d = this.defaults;
    const before = this.req.model;
    const cpus = this.initial.cpus ?? d?.cpus ?? null;
    const memory = this.initial.memory_mb ?? d?.memory_mb ?? null;
    // Only one of the two saved: the other is the agent's own, as before.
    const none = cpus === null && memory === null;
    if (!this.sizePicked) {
      // The memory is what the runtime takes: off the 0.5 GB step or above this
      // computer's RAM it is adjusted, with a note under Size.
      const mem = normalizeMemory(none ? DEFAULT_SIZE.memory_mb : (memory ?? a.memory_mb), hostLimits().memoryGb);
      this.req = { ...this.req, cpus: none ? DEFAULT_SIZE.cpus : (cpus ?? a.cpus), memory_mb: mem.mb };
      this.memoryNote = mem.note;
    }
    this.req = {
      ...this.req,
      model: this.initial.model ?? (this.req.model && a.models.includes(this.req.model) ? this.req.model : (d?.models[a.name] ?? a.default_model))
    };
    // Another model needs other credentials: the last answer is stale.
    if (this.req.model !== before) this.markChecking();
    this.refresh();
  }

  protected updated(changed: Map<PropertyKey, unknown>): void {
    // The projects are known only now: the one that was asked for has its folders and repositories.
    if (changed.has("projects") && changed.get("projects") === null && !this.choiceTouched) {
      this.choose(choiceFrom(this.initial, this.projects ?? []));
      void this.loadSetup();
    }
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
    // A new model or mode changes the credentials that apply: the last answer is stale.
    const modeChanged = "headless_prompt" in patch && (patch.headless_prompt === null) !== (this.req.headless_prompt === null);
    if ("model" in patch || "sources" in patch || modeChanged) this.markChecking();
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
    if (!patch) void this.loadSetup();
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
      }
    } catch (err) {
      clearTimeout(timer);
      // Create checks the same in the core.
      if (seq === this.checkSeq) {
        this.check = { errors: [], notes: [] };
        this.checking = false;
      }
      console.warn(`nanosb: agent_check failed: ${toApiError(err).message}`);
    }
  }

  /** Another project, or other folders or repositories: the request follows. */
  private choose(choice: Choice): void {
    this.choice = choice;
    const next = requestOf(choice, this.startsNow());
    // Only a copy of a repository has a branch.
    this.set(next.project_mode === "git" ? next : { ...next, branch: null });
  }

  /**
   * Start as the project's last sandbox did (`project_setup_get`): its folders or
   * repositories until they are changed here, and its skills, MCP servers and Secrets &
   * variables until one of them is ticked by hand; a project with none goes back to the
   * store defaults.
   */
  private async loadSetup(): Promise<void> {
    const seq = ++this.setupSeq;
    const id = this.choice.project;
    let setup: ProjectSetup | null = null;
    try {
      setup = id ? await projectSetupGet(id) : null;
    } catch (err) {
      console.warn(`nanosb: could not read the project's setup: ${toApiError(err).message}`);
    }
    if (seq !== this.setupSeq) return;
    if (setup?.sources && !this.choiceTouched) this.startAsBefore(setup.sources);
    const i = this.initial;
    if (this.picksTouched || i.skills !== undefined || i.mcp !== undefined || i.picks !== undefined) return;
    if (setup) {
      const picks = this.envRows.length > 0 ? knownPicks(this.envRows, setup.picks) : setup.picks;
      this.setupFrom = this.projectLabel();
      this.set({ skills: setup.skills, mcp: setup.mcp, picks });
    } else if (this.setupFrom !== null) {
      this.setupFrom = null;
      const none = { picked: [], excluded: [] };
      this.set({ skills: none, mcp: none, picks: none });
    }
  }

  private startAsBefore(last: Sources): void {
    this.starts = { ...this.starts, ...startsOf(last) };
    const next = choiceOf(this.project, last, this.choice);
    this.choose(next);
  }

  /** The chosen project, once the projects are known. */
  private get project(): ProjectEntry | undefined {
    return projectAt(this.choice.project, this.projects ?? []);
  }

  private projectLabel(): string {
    return this.project?.name ?? "";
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
    // So does the field that adds a folder or a repository.
    if (e.key === "Escape" && e.composedPath().some((n) => n instanceof NsbSourceList && n.adding)) return;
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

  /** The timeout's text: kept as typed; the request takes it only when it passes its rule. */
  private setTimeoutText(text: string): void {
    this.timeoutText = text;
    this.setTimeoutSecs();
  }

  /** The numbers are above what this computer has (a saved size of another one, a changed computer). */
  private tooBig(): boolean {
    const { cpus, memory_mb } = this.req;
    return problem(String(cpus ?? ""), RULES.cpus()) !== "" || (memory_mb !== null && problem(String(memory_mb / 1024), RULES.memoryGb()) !== "");
  }

  private setSize(name: string): void {
    const size = SIZES.find((s) => s.name === name);
    if (!size) return;
    this.sizePicked = true;
    this.memoryNote = "";
    this.set({ cpus: size.cpus, memory_mb: size.memory_mb });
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
      if (!(await this.copyFirst())) return;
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

  /** The copies on this computer that the sandbox's clones come from: each repository without one is copied now. False when that was cancelled. */
  private async copyFirst(): Promise<boolean> {
    if (this.choice.kind !== "repositories") return true;
    try {
      for (const s of ticked(this.choice).filter((r) => r.copy === null)) {
        this.copyProgress = null;
        this.copying = { id: ++copies, name: s.name };
        const copied = await projectCopy(this.copying.id, s.value, (p) => (this.copyProgress = p));
        if (copied === null) return false;
        const repositories = this.choice.repositories.map((r) => (r.value === s.value ? { ...r, copy: copied.path } : r));
        this.choice = { ...this.choice, repositories };
        this.req = { ...this.req, ...requestOf(this.choice, this.startsNow()) };
      }
      return true;
    } finally {
      this.copying = null;
    }
  }

  /** Stop the copy that runs; else close. */
  private cancel(): void {
    if (this.copying === null) return this.close();
    projectCopyCancel(this.copying.id).catch((err: unknown) => (this.error = errorText(err)));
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

  /** A grid label: clicking it focuses its control (the control is named by its own `label`). */
  private lab(text: string, id: string) {
    return html`<label @click=${() => this.renderRoot.querySelector<HTMLElement>(`#${id}`)?.focus()}>${text}</label>`;
  }

  /** The project list: another project offers its own folders and repositories. */
  private pickProject(value: string): void {
    if (value === NEW_PROJECT) {
      // The field shows the project again.
      this.requestUpdate();
      this.addingProject = true;
      return;
    }
    this.choiceTouched = false;
    const next = choiceOf(projectAt(value, this.projects ?? []), null, this.choice);
    this.choose(next);
    void this.loadSetup();
  }

  /** What was changed under Works with. */
  private change(choice: Choice): void {
    this.choiceTouched = true;
    this.choose(choice);
  }

  /** New project: it is the form's project then. */
  private renderNewProject() {
    return html`<nsb-project-dialog
      .open=${this.addingProject}
      @nsb-close=${(e: Event) => {
        // Not the sheet's own.
        e.stopPropagation();
        this.addingProject = false;
      }}
      @nsb-project-saved=${(e: CustomEvent<SavedProject>) => {
        e.stopPropagation();
        this.addingProject = false;
        this.projects = e.detail.projects;
        this.pickProject(e.detail.id);
        this.dispatchEvent(new CustomEvent("nsb-project-added", { bubbles: true, composed: true }));
      }}
    ></nsb-project-dialog>`;
  }

  /** Project: none, one of the known ones by name, or a new one. */
  private renderProjectPick() {
    return html`${this.lab("Project", "project")}
        <nsb-select
          id="project"
          label="Project"
          .options=${projectOptions(this.projects ?? [])}
          .value=${live(this.project?.id ?? "")}
          ?disabled=${this.busy}
          @change=${(e: Event) => this.pickProject(eventValue(e))}
        ></nsb-select>`;
  }

  private renderSourceList(kind: SourceKind, items: readonly Source[], chips?: Readonly<Record<string, RepositoryChip>>) {
    return html`<nsb-source-list
        id=${kind}
        pick
        .kind=${kind}
        .items=${items}
        .from=${this.projectLabel()}
        .chips=${chips ?? {}}
        ?check=${chips === undefined}
        ?disabled=${this.busy}
        @nsb-source-tick=${(e: CustomEvent<SourceTick>) => this.change(tick(this.choice, e.detail.value, e.detail.on))}
        @nsb-source-add=${(e: CustomEvent<Source>) => this.change(add(this.choice, e.detail))}
        @nsb-source-drop=${(e: CustomEvent<string>) => this.change(drop(this.choice, e.detail))}
      ></nsb-source-list>`;
  }

  /** Works with: folders or Git repositories, one or more or none of them. */
  private renderSources() {
    const { choice } = this;
    const others = choice.kind === "folders" ? ticked(choice).map((s) => ({ name: s.name, who: workingIn(this.sandboxes, s.value) })).filter((o) => o.who.length > 0) : [];
    return html`${this.lab("Works with", "works-with")}
      <nsb-segmented
        id="works-with"
        label="Works with"
        .options=${WORKS_WITH}
        .value=${choice.kind}
        ?disabled=${this.busy}
        @change=${(e: Event) => this.change({ ...choice, kind: eventValue(e) as SourceKind })}
      ></nsb-segmented>
      <p class="help sources">${helpOf(choice.kind)}</p>
      ${this.renderSourceList(choice.kind, choice[choice.kind])}
      ${this.wrongRepositories().map((s) => html`<p class="help err">${s.name}: ${repositoryLook(s.value)?.problem}</p>`)}
      ${this.wrongRepositories().length > 0 ? html`<div><nsb-button size="sm" class="look-again" ?disabled=${this.busy} @click=${() => lookAt(this.wrongRepositories().map((s) => s.value), true)}>Check again</nsb-button></div>` : nothing}
      ${choice.kind === "repositories" ? this.renderStarts(ticked(choice), repositoryLook) : nothing}
      ${others.map((o) => html`<p class="help folder note">${folderHelp(o.name, o.who)}</p>`)}`;
  }

  /** The chosen branches to start from, without those that are known to be gone. */
  private startsNow(): Starts {
    const there = ([address, branch]: [string, string]) => {
      const all = repositoryLook(address)?.branches ?? [];
      return all.length === 0 || all.includes(branch);
    };
    return Object.fromEntries(Object.entries(this.starts).filter(there));
  }

  /** The branch to start from, for each of `chosen` whose branches are `known`. */
  private renderStarts(chosen: readonly Source[], known: (address: string) => { branches: readonly string[]; base: string | null } | null | undefined) {
    return repeat(
      chosen.filter((s) => (known(s.value)?.branches.length ?? 0) > 0),
      (s) => s.value,
      (s, i) => html`${this.lab(chosen.length > 1 ? `Start branch of ${s.name}` : "Start branch", `start-${i}`)}<nsb-select
          id=${`start-${i}`}
          label=${`Start branch of ${s.name}`}
          .options=${(known(s.value)?.branches ?? []).map((b) => ({ value: b, label: b }))}
          .value=${live((known(s.value)?.branches.includes(this.starts[s.value]) ? this.starts[s.value] : known(s.value)?.base) ?? "")}
          ?disabled=${this.busy}
          @change=${(e: Event) => {
            this.starts = { ...this.starts, [s.value]: eventValue(e) };
            this.choiceTouched = true;
            this.choose(this.choice);
          }}
        ></nsb-select>`
    );
  }

  /** The branch of its clone (Git repo). */
  private renderBranch() {
    return html`${this.lab("Name of its branch", "branch")}
      <nsb-text-field
        id="branch"
        label="Name of its branch"
        placeholder=${BRANCH_PLACEHOLDER}
        ${fieldRules(RULES.branch)}
        .error=${checkText(this.check.errors, "branch")}
        help=${checkText(this.check.notes, "branch") || (ticked(this.choice).length > 1 ? "Optional. It has this name in each repository." : "Optional. Without one it is named automatically.")}
        .value=${this.req.branch ?? ""}
        @change=${(e: Event) => this.set({ branch: optional(eventValue(e)) })}
      ></nsb-text-field>`;
  }

  /** A group of the form, with a title or (as "") only its fields' labels. */
  private group(key: string, title: string, body: unknown) {
    if (title === "") return html`<section class="grp ${key}">${body}</section>`;
    return html`<section class="grp ${key}" aria-labelledby="sec-${key}"><h4 id="sec-${key}">${title}</h4>${body}</section>`;
  }

  /** Agent (the cards), then Model. */
  private renderAgentGroup() {
    const r = this.req;
    const models = (this.option()?.models ?? []).map((m) => ({ value: m }));
    return this.group(
      "agent",
      "",
      html`<div class="form">
          <label>Agent</label>
          ${this.renderAgents()}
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

  /** Project, and what the agent works with. */
  private renderProjectGroup() {
    return this.group(
      "project",
      "",
      html`<div class="form">
        ${this.renderProjectPick()} ${this.renderSources()}
        ${this.req.project_mode === "git" ? this.renderBranch() : nothing}
        ${this.setupFrom ? html`<p class="help setup">${setupHelp(this.setupFrom)}</p>` : nothing}
      </div>`
    );
  }

  private renderName() {
    const r = this.req;
    return this.group(
      "name",
      "",
      html`<div class="form">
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
      </div>`
    );
  }

  /** Mode, then the Task (alone) or the Permissions (with someone there). */
  private renderRunGroup() {
    const r = this.req;
    const headless = r.headless_prompt !== null;
    return this.group(
      "run",
      "",
      html`<div class="form">
        ${this.lab("Mode", "mode")}
        <nsb-segmented
          id="mode"
          label="Mode"
          .options=${MODES}
          .value=${headless ? "headless" : "interactive"}
          @change=${(e: Event) => this.setMode(eventValue(e) === "headless")}
        ></nsb-segmented>
        <p class="help mode">${headless ? NON_INTERACTIVE_HELP : INTERACTIVE_HELP}</p>
        ${headless
          ? html`${this.lab("Task", "prompt")}
              <nsb-text-field
                id="prompt"
                multiline
                label="Task"
                placeholder="Fix the failing tests and explain the cause"
                ${fieldRules(RULES.prompt)}
                .value=${r.headless_prompt ?? ""}
                @change=${(e: Event) => this.set({ headless_prompt: eventValue(e) })}
              ></nsb-text-field>`
          : html`${this.lab("Permissions", "permissions")}
              <nsb-segmented
                id="permissions"
                label="Permissions"
                .options=${permissionOptions()}
                .value=${r.permissions ?? "default"}
                @change=${(e: Event) => this.set({ permissions: eventValue(e) === "default" ? null : eventValue(e) })}
              ></nsb-segmented>
              <p class="help permissions">${permissionHelp(r.permissions)}</p>`}
      </div>`
    );
  }

  /**
   * Resources: Size (Small, Standard, Large) and Timeout. What a size has is in
   * the docs, not here. A saved size with other numbers is kept, by its name in
   * the line under the choice, until one is picked.
   */
  private renderResourcesGroup() {
    const size = sizeName(this.req.cpus, this.req.memory_mb);
    const notes = [this.memoryNote, checkText(this.check.notes, "cpus"), checkText(this.check.notes, "memory")].filter((n) => n !== "");
    return this.group(
      "resources",
      "",
      html`<div class="form">
          ${this.lab("Size", "size")}
          <nsb-segmented id="size" label="Size" .options=${sizeOptions(hostLimits())} .value=${live(size)} @change=${(e: Event) => this.setSize(eventValue(e))}></nsb-segmented>
          ${this.tooBig() ? html`<p class="help size err" role="alert">${TOO_BIG}</p>` : html`<p class="help size">${sizeHelp(size)}</p>`}
          ${notes.map((n) => html`<p class="help note">${n}</p>`)}
          ${this.lab("Lands after", "timeout")}
          <div class="unit">
            <nsb-text-field
              id="timeout"
              type="number"
              label="Lands after"
              placeholder="No limit"
              ${fieldRules(RULES.timeoutIn(UNIT_SECS[this.timeoutUnit]))}
              .value=${live(this.timeoutText)}
              @input=${(e: Event) => this.setTimeoutText(eventValue(e))}
            ></nsb-text-field>
            <nsb-select id="timeout-unit" label="Unit of the time" .options=${timeoutUnits()} .value=${this.timeoutUnit} @change=${(e: Event) => this.setTimeoutUnit(eventValue(e))}></nsb-select>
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
    return html`${this.renderProjectGroup()} ${this.renderName()} ${this.renderAgentGroup()} ${this.renderRunGroup()} ${this.renderResourcesGroup()}
    <section class="grp gets" aria-labelledby="sec-gets"><h4 id="sec-gets">What it gets</h4>
      <div class="skills">${this.renderSkills()}</div>
      <div class="mcp">${this.renderMcp()}</div>
      <div class="artifacts">${this.renderArtifacts()}</div>
    </section>
    ${this.group(
      "env",
      "Secrets & variables",
      html`${this.renderEnv()}${this.droppedPicks > 0 ? html`<p class="help dropped" role="note">${droppedPicksNote(this.droppedPicks)}</p>` : nothing}`
    )}`;
  }

  render() {
    return html`<div role="dialog" aria-modal="true" aria-labelledby="new-title">
      <header>
        <h3 id="new-title">Launch an agent</h3>
        ${this.catalog.length > 4
          ? html`<button class="more" @click=${() => (this.allAgents = !this.allAgents)}>${this.allAgents ? html`Fewer agents${barIcon("chevUp", "i chev")}` : html`All agents (${this.catalog.length})${barIcon("chev", "i chev")}`}</button>`
          : nothing}
        <nsb-icon-button label="Close" title="Close (Esc)" @click=${() => this.close()}>${barIcon("x")}</nsb-icon-button>
      </header>
      ${this.renderNewProject()}
      <div class="body">${this.renderForm()}</div>
      ${this.renderFoot()}
    </div>`;
  }

  /** The `/add` line, what is wrong and the buttons, for a sandbox on this computer. */
  private renderFoot() {
    const chosen = this.option() !== undefined;
    const invalid = [...this.fieldErrors(), ...this.blockers()];
    const blockers = this.blockers();
    // A missing runtime file: the sandbox could not start, so Create waits (the reason above the buttons).
    const blocked = filesBlock(this.files, this.req.headless_prompt === null);
    // What the /add line can't say (it stays copyable: the rest is the same request).
    const leftOut = addLineNote(addLineLeavesOut(this.req, this.option()));
    // A missing key can be set: the way there stands with the reason.
    const keys = !this.checking && this.check.errors.some((e) => e.field === "credentials");
    // The line has one folder or repository at most.
    const whole = this.req.project !== null || ticked(this.choice).length === 0;
    return html`${this.commandNote === null && whole
        ? html`<div class="cmdline"><code>$ ${this.command.split(" ").map((t) => html`<span class="tok">${t}</span> `)}</code><button @click=${() => void this.copyCommand()}>${barIcon("copy", "i sm")}copy</button>${leftOut ? html`<p class="left-out">${leftOut}</p>` : nothing}</div>`
        : nothing}
      ${this.error ? html`<div class="error" role="alert">${this.error}</div>` : nothing}
      ${blocked && !this.error ? html`<div class="error files" role="alert">${blocked}</div>` : nothing}
      ${blockers.length > 0 && !this.error ? html`<div class="error blockers" role="alert">${blockers.map((m) => html`<p>${m}</p>`)}</div>` : nothing}
      ${this.copying
        ? html`<div class="cmdline note" role="status">Copying ${this.copying.name} to this computer: ${this.copyProgress?.step ?? "Connecting"}…${this.copyProgress?.percent == null ? "" : ` ${this.copyProgress.percent}%`}</div>`
        : nothing}
      <footer>
        ${keys ? html`<nsb-button class="keys" variant="outline" @click=${() => this.openProviderKeys()}>Open Provider keys</nsb-button>` : nothing}
        <button class="btn" @click=${() => this.cancel()}>Cancel</button>
        <button class="btn primary" ?disabled=${this.busy || !chosen || invalid.length > 0 || blocked !== null || this.checking} title=${invalid[0] ?? blocked ?? (this.checking ? "Checking…" : nothing)} @click=${() => void this.submit()}>
          ${this.busy ? "Launching…" : "Launch"}
        </button>
      </footer>`;
  }
}

customElements.define("nsb-new-agent", NsbNewAgent);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-new-agent": NsbNewAgent;
  }
}
