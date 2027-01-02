import { LitElement, html, nothing } from "lit";
import { errorText, notifyError, openSettings } from "../errors";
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
import { barIcon, whereIcon } from "./icons";
import "./nsb-gets";
import "./nsb-image-check";
import "./nsb-place-entry-dialog";
import type { NsbPlaceEntryDialog, PlaceSavedDetail } from "./nsb-place-entry-dialog";
import type { GetsEvent } from "../gets";
import "./nsb-launch-library";
import type { LibraryPicks, LibraryStore } from "./nsb-launch-library";
import "./nsb-launch-volumes";
import { type KeptIn, type VolumeChoice, extraProblems, homeChoice, homeChoices, homeOther, keptInHelp, volumeChoices } from "../launch-volumes";
import type { ExtraVolume } from "../ipc/bindings/ExtraVolume";
import type { VolumeRow } from "../ipc/bindings/VolumeRow";
import { NO_ROWS, envLines, filled, rowNameError, rowValueError, rowsError, withPasted } from "../own-vars";
import type { OwnVar } from "../ipc/bindings/OwnVar";
import "./nsb-agent-icon";
import { modHeld } from "../keymap";
import type { AgentOption } from "../ipc/bindings/AgentOption";
import type { NewAgentReq } from "../ipc/bindings/NewAgentReq";
import type { CopyProgress } from "../ipc/bindings/CopyProgress";
import type { SavedProject } from "../ipc/bindings/SavedProject";
import type { Sources } from "../ipc/bindings/Sources";
import type { SandboxRow } from "../ipc/bindings/SandboxRow";
import "./nsb-project-dialog";
import { NsbSourceList, type RepositoryChip, type SourceFacts, type SourceStart, type SourceTick } from "./nsb-source-list";
import { type Choice, NO_CHOICE, type Source, type SourceKind, type Starts, add, choiceFrom, choiceOf, drop, helpOf, requestOf, startsOf, tick, ticked } from "../launch-sources";
import type { SandboxDefaults } from "../ipc/bindings/SandboxDefaults";
import { addonChoose, agentCheck, agentCreate, agentsCatalog, envKeys, projectCopy, projectCopyCancel, projectSetupGet, runtimeFiles, toApiError, volumeList } from "../ipc/client";
import type { CreateCheck } from "../ipc/bindings/CreateCheck";
import type { RuntimeFiles } from "../ipc/bindings/RuntimeFiles";
import { filesBlock } from "../runtime-state";
import type { PickRow } from "../ipc/bindings/PickRow";
import { envFileVars, storeImportPreview, storeList } from "../ipc/env";
import { rowsFromStores } from "../entry-picks";
import { pickEnvFile } from "./nsb-env-editor";
import { mcpList } from "../ipc/mcp";
import type { McpEntry } from "../ipc/bindings/McpEntry";
import { agentHasMcp } from "../mcp";
import { effectiveMcpIds } from "../mcp-picks";
import { connectNotice } from "../mcp-check";
import { MCP_CHANGED_EVENT, type McpChangedDetail } from "../mcp-sync";
import { notify } from "../notices";
import { HERE, PlaceForm, runsOnOptions, staysText } from "../place-form";
import type { AddOnAccess } from "../ipc/bindings/AddOnAccess";
import type { AddOnField } from "../ipc/bindings/AddOnField";
import type { AddOnListed } from "../ipc/bindings/AddOnListed";
import type { AddOnLink } from "../ipc/bindings/AddOnLink";
import type { AddOnPlace } from "../ipc/bindings/AddOnPlace";
import "@nanosandbox/ui/switch";
import type { NsbSwitch } from "@nanosandbox/ui/switch";
import { skillsList } from "../ipc/skills";
import type { SkillEntry } from "../ipc/bindings/SkillEntry";
import {
  AGENT_DEFAULT,
  BRANCH_PLACEHOLDER,
  CUSTOM,
  IMAGE_PLACEHOLDER,
  INTERACTIVE_HELP,
  KEEP_OPTIONS,
  LANDS_OWN,
  NAME_PLACEHOLDER,
  NEW_PROJECT,
  NON_INTERACTIVE_HELP,
  OTHER_MODEL,
  WORKS_WITH,
  checkText,
  droppedPicksNote,
  emptyRequest,
  folderHelp,
  keepHelp,
  knownPicks,
  landsAfter,
  landsOptions,
  landsValue,
  missingKeysMessage,
  missingSecretMessage,
  modelOptions,
  optional,
  ownTime,
  permissionHelp,
  permissionOptions,
  projectOptions,
  timeParts,
  workingIn
} from "../new-agent";
import { isHere, projectAt, repositoryName, idHere, joinProjects, thisComputer, type Project } from "../projects";
import { RepositoryLooks, lookAt, repositoryLook } from "../repository-looks";
import { DEFAULT_SIZE, SIZES, sizeHelp, sizeName, sizeOptions } from "../sizes";
import { RULES, fieldRules, hostLimits, normalizeMemory, problem } from "../validation";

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

/** What is known of a repository. */
type Known = { branches: readonly string[]; base: string | null; problem: string | null; give?: AddOnLink | null } | null | undefined;

/** Detail of `nsb-created`: the new (loading) pane. */
export interface CreatedDetail {
  paneId: number;
}

/** The form as it is kept while Settings is open: with the values of its own variables, in memory only. */
export type KeptForm = NewAgentReq & { own?: readonly OwnVar[] };

/** Shown when the numbers a sandbox would get are more than this computer has. */
const TOO_BIG = "This computer is too small for this size. Pick a smaller one.";

/** The fields of a place that are pills, as the form's own ones. */
const PILL_FIELDS: readonly string[] = ["permissions", "home", "size", "time"];

const NO_TASK = "Say what the agent should do.";

/** The fields of a place that have their own spot in the form; the others follow the time. */
const KNOWN_FIELDS: readonly string[] = ["branch", "name", "image", "model", "task", "home_volume", "home_name", "hours", "minutes", ...PILL_FIELDS];

const TASK_PLACEHOLDER = "Fix the failing tests and explain the cause";
const PLACEHOLDERS: Readonly<Record<string, string>> = { name: NAME_PLACEHOLDER, image: IMAGE_PLACEHOLDER, branch: BRANCH_PLACEHOLDER, task: TASK_PLACEHOLDER };

/** The chip of a repository, as a place sees it. */
const ACCESS_CHIPS: Record<AddOnAccess, RepositoryChip> = {
  public: { text: "Public", tone: "ok" },
  private: { text: "Private", tone: "info" },
  none: { text: "No access", tone: "warn" }
};

/**
 * The Launch an agent sheet: the web app's launch form, with the same fields in the same order and
 * words, and beside them what only this computer has: Runs on, folders, no time limit and an env file.
 * Project (one of the known ones, or none) / works with (the folders or the Git repositories
 * it starts with, ticked from the project's or added only for this sandbox) / name / agent / model /
 * mode / task or permissions / size / time / what it gets ({@link NsbLaunchLibrary}) / the variables
 * that only it gets. The fields scroll inside the sheet; the header and the buttons stay in view.
 * A provider key that is missing is said above the buttons, with the way to
 * Settings → Provider keys. Create sends the picks as ids, never a value; the values of the
 * sandbox's own variables travel beside the request. Create never waits for the check of a server,
 * and afterwards one notification names the servers still waiting for the user.
 * With an add-on that has places, Runs on follows the name: the project sets it, or without one it is chosen. In a place the fields that it asks for are
 * drawn where the form has them ({@link PlaceForm}); nothing else of the sheet is sent there.
 * Fires `nsb-close`, `nsb-created-away` (made in a place), `nsb-created` (detail: {@link CreatedDetail}) and
 * `nsb-keep-sheet` (detail: the form, while Settings is open) and `nsb-project-added` (a project was made).
 */
export class NsbNewAgent extends LitElement {
  static properties = {
    catalog: { attribute: false },
    places: { attribute: false },
    runsOn: { state: true },
    starts: { state: true },
    initial: { attribute: false },
    defaults: { attribute: false },
    req: { state: true },
    memoryNote: { state: true },
    time: { state: true },
    typingModel: { state: true },
    own: { state: true },
    alone: { state: true },
    checking: { state: true },
    choice: { state: true },
    copying: { state: true },
    copyProgress: { state: true },
    artifactsProblem: { state: true },
    check: { state: true },
    droppedPicks: { state: true },
    envStatus: { state: true },
    error: { state: true },
    busy: { state: true },
    envRows: { state: true },
    skills: { state: true },
    mcpServers: { state: true },
    volumes: { state: true },
    kept: { state: true },
    tried: { state: true },
    files: { state: true },
    sandboxes: { attribute: false },
    projects: { attribute: false },
    addingProject: { state: true }
  };

  /** The sandboxes there are: who else works in the folder. */
  sandboxes: SandboxRow[] = [];
  /** The known projects; null while they are read. */
  projects: Project[] | null = null;
  /** The New project dialog is open. */
  addingProject = false;

  /** The runtime files sandboxes need that are missing (`runtime_files`): Create waits for them. */
  files: RuntimeFiles | null = null;

  /** Agents to offer; loaded on connect when not given. */
  catalog: AgentOption[] = [];
  /** The add-on's places, where a sandbox can run too: none without one. */
  places: AddOnPlace[] = [];
  /** Runs on: {@link HERE}, or a place's id. */
  runsOn: string = HERE;
  /** A project that was made here, until the list has it. */
  private addedProject: string | null = null;
  /** The branch picked for a repository in a place, by its address. */
  private starts: Readonly<Record<string, string>> = {};
  /** The extra volumes for the place: it has its own ones. */
  private placeExtras: ExtraVolume[] = [];
  private readonly placeForm = new PlaceForm(() => this.requestUpdate());
  /** Prefill (e.g. a project picked from Recent projects). */
  initial: Partial<KeptForm> = {};
  /**
   * Settings → Sandboxes: used for anything `initial` leaves out.
   * Changing a field in the sheet never changes them.
   */
  defaults: SandboxDefaults | null = null;

  req: NewAgentReq = emptyRequest("claude");
  /** Why the memory sent differs from the saved value ("" when it does not): shown under Size. */
  memoryNote = "";
  /** Own time: the typed hours and minutes; null while one of the times is chosen. */
  time: { hours: string; minutes: string } | null = null;
  /** A model's name is typed. */
  typingModel = false;
  /** Only for this sandbox: its variables, each with its value. */
  own: readonly OwnVar[] = NO_ROWS;
  /** In a place: the agent does one task alone. */
  alone = false;
  /** An `agent_check` for the current agent / model / mode is on its way: Credentials says Checking… and Create waits. */
  checking = true;
  /** The Interactive permission level, kept while the mode is Headless. */
  private interactivePermissions: string | null = null;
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
  /** Every Secrets and Environment entry, for the picker (Secrets first). */
  envRows: PickRow[] = [];
  /** The Skills store (the Skills group's rows). */
  skills: SkillEntry[] = [];
  /** The MCP store (the MCP servers group's rows). */
  mcpServers: McpEntry[] = [];
  private envStore = "encrypted secret store";
  /** What can be added under Extra volumes. */
  volumes: VolumeChoice[] = [];
  private volumeRows: VolumeRow[] = [];
  /** Launch was clicked while a field was wrong: the footer says the first reason until none is. */
  private tried = false;
  /** The volume that keeps the files. It stays while a check is on its way. */
  kept: KeptIn = {};
  /** The image that was typed, kept while an agent is chosen. */
  private image = "";
  /** The agent that a project's image took the place of. */
  private agentBefore: string | null = null;

  /** What it gets is what the project's last sandbox had. */
  private asBefore = false;
  /** A picker was ticked by hand (or prefilled): a project's saved setup no longer replaces it. */
  private picksTouched = false;
  private setupSeq = 0;

  /** A size was picked in this sheet: an agent switch keeps it. */
  private sizePicked = false;
  private checkSeq = 0;
  /** The last check that was answered. */
  private checkedSeq = 0;
  private checkTimer: ReturnType<typeof setTimeout> | null = null;
  private readonly onKey = (e: KeyboardEvent) => this.handleKey(e);

  protected readonly looks = new RepositoryLooks(this);

  static styles = newAgentStyles;

  /** How long the sheet waits for `agent_check` before Create goes ahead without it. */
  static checkTimeoutMs = 10_000;

  /** The person is on the page where access is given. */
  private giving = false;

  connectedCallback(): void {
    super.connectedCallback();
    window.addEventListener("keydown", this.onKey, true);
    window.addEventListener("focus", this.onFocus);
    window.addEventListener(MCP_CHANGED_EVENT, this.onMcpChanged);
    this.reset();
    if (this.catalog.length === 0) void this.loadCatalog();
    void this.loadStores();
    void this.loadSkills();
    void this.loadMcp();
    void this.loadVolumes();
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

  private async loadVolumes(): Promise<void> {
    try {
      this.volumeRows = await volumeList();
      this.volumes = volumeChoices(this.volumeRows, Date.now());
    } catch (err) {
      // None can be added then.
      console.warn(`nanosb: could not list the volumes: ${toApiError(err).message}`);
    }
  }

  /** Load .env file: kept as the sandbox's env file (read when it starts), once it can be read. */
  private async loadEnvFile(): Promise<void> {
    try {
      const path = await pickEnvFile("Load .env file");
      if (!path) return;
      if (this.place) {
        // Not sent as a file: its lines are in the form like typed ones.
        const vars = (await envFileVars(path)).map(([name, value]) => ({ name, value }));
        if (vars.length === 0) this.error = "The .env file has no variables.";
        else this.setOwn(withPasted(this.own, -1, vars));
        return;
      }
      await storeImportPreview(path);
      this.set({ env_file: path });
    } catch (err) {
      this.error = `Could not read the .env file: ${errorText(err)}`;
    }
  }

  private readonly onStale = (e: CustomEvent<LibraryStore>): void => {
    if (e.detail === "skills") void this.loadSkills();
    else if (e.detail === "mcp") void this.loadMcp();
    else void this.loadStores();
  };

  /** What it gets, from the stores of this computer. */
  private renderLibrary() {
    const { skills, mcp, picks, artifacts } = this.req;
    return html`<nsb-launch-library
      .agent=${this.req.agent}
      .project=${this.choice.project}
      .alone=${this.req.headless_prompt !== null}
      .skills=${this.skills}
      .servers=${this.mcpServers}
      .rows=${this.envRows}
      .picked=${{ skills, mcp, picks, artifacts }}
      .store=${this.envStore}
      ?disabled=${this.busy}
      @nsb-library-pick=${(e: CustomEvent<Partial<LibraryPicks>>) => {
        if (!("artifacts" in e.detail)) this.picksTouched = true;
        this.set(e.detail);
      }}
      @nsb-library-stale=${this.onStale}
      @problem=${(e: CustomEvent<string>) => (this.artifactsProblem = e.detail)}
    ></nsb-launch-library>`;
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    window.removeEventListener("keydown", this.onKey, true);
    window.removeEventListener("focus", this.onFocus);
    window.removeEventListener(MCP_CHANGED_EVENT, this.onMcpChanged);
    if (this.checkTimer !== null) clearTimeout(this.checkTimer);
    this.checkTimer = null;
    this.placeForm.stop();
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
    this.tried = false;
    const d = this.defaults;
    const { own, ...initial } = this.initial;
    this.own = own && own.length > 0 ? own : NO_ROWS;
    const saved = d?.agent && (this.catalog.length === 0 || this.catalog.some((a) => a.name === d.agent)) ? d.agent : null;
    const agent = this.initial.agent ?? saved ?? this.catalog[0]?.name ?? "claude";
    this.req = {
      ...emptyRequest(agent),
      timeout_secs: d?.timeout_secs ?? null,
      permissions: d?.permissions ?? null,
      ...initial,
      own_env: filled(this.own).map((v) => v.name)
    };
    this.choice = choiceFrom(this.initial, this.projects ?? []);
    this.choiceTouched = this.initial.sources != null;
    this.image = this.req.image ?? "";
    this.kept = {};
    this.starts = startsOf(this.initial.sources);
    this.req = { ...this.req, ...requestOf(this.choice, this.startsNow()) };
    this.sizePicked = false;
    // Headless sends no permission level; a prefilled one is the Interactive choice.
    this.interactivePermissions = this.req.permissions;
    if (this.req.headless_prompt !== null) this.req = { ...this.req, permissions: null };
    this.markChecking();
    this.typingModel = false;
    this.time = landsValue(this.req.timeout_secs) === LANDS_OWN ? timeParts(this.req.timeout_secs) : null;
    this.applyAgentDefaults();
  }

  /**
   * What is wrong with the form, as "Field: reason" (the validation table;
   * empty when Create can run), top to bottom. Never replaced by a default: a click
   * on Launch says it, and launches nothing.
   */
  fieldErrors(): string[] {
    const r = this.req;
    const all: [string, string][] = [
      ["Name", problem(r.name ?? "", RULES.name) || checkText(this.check.errors, "name")],
      ["Branch", r.project_mode === "folder" ? "" : problem(r.branch ?? "", RULES.branch) || checkText(this.check.errors, "branch")],
      ["Image", this.custom ? problem(r.image ?? "", RULES.imageRef) : ""],
      ["Model", problem(r.model ?? "", RULES.model)],
      ["Task", r.headless_prompt === null ? "" : problem(r.headless_prompt, RULES.prompt)],
      [this.kept.new_home ? "Name of the volume" : "Volume", this.homeError()],
      ["Extra volumes", this.check.errors.find((m) => m.field === "volumes")?.message ?? ""],
      ["Size", this.tooBig() ? TOO_BIG : ""],
      ["Lands after", this.timeError()],
      ["Only for this sandbox", rowsError(this.own)]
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
    // These show under their own field.
    const core = this.check.errors.filter((m) => !["branch", "name", "home", "volumes"].includes(m.field)).map((m) => m.message);
    return [missingKeysMessage(keys), missingSecretMessage(this.envRows, this.req.picks), this.artifactsProblem, ...core].filter((m) => m !== "");
  }

  /** What the footer says of `wrong` repositories ("" for none). */
  private repositoriesWrong(wrong: number): string {
    return wrong === 0 ? "" : wrong === 1 ? "One repository can't be used yet." : `${wrong} repositories can't be used yet.`;
  }

  /** The ticked repositories that can't be copied. One with a copy on this computer starts from that. */
  private wrongRepositories(): Source[] {
    if (this.choice.kind !== "repositories") return [];
    return ticked(this.choice).filter((s) => (s.copy === null || isHere(s.value)) && !!repositoryLook(s.value)?.problem);
  }

  private option(): AgentOption | undefined {
    return this.catalog.find((a) => a.name === this.req.agent);
  }

  /** It runs an image of the user's own, not one of the agents. */
  private get custom(): boolean {
    return this.req.agent === CUSTOM;
  }

  /**
   * The model follows the chosen agent unless it is prefilled. The size is the
   * one picked in this sheet, else prefilled or saved numbers, else
   * {@link DEFAULT_SIZE}: no agent has a size of its own here.
   */
  private applyAgentDefaults(): void {
    const a = this.option() ?? (this.custom ? { ...DEFAULT_SIZE, name: CUSTOM, models: [] as string[] } : undefined);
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
      model: this.initial.model ?? (this.req.model && a.models.includes(this.req.model) ? this.req.model : (d?.models[a.name] ?? null))
    };
    // Another model needs other credentials: the last answer is stale.
    if (this.req.model !== before) this.markChecking();
    this.refresh();
  }

  protected updated(changed: Map<PropertyKey, unknown>): void {
    // The projects are known only now: the one that was asked for has its folders and repositories.
    if (changed.has("projects") && changed.get("projects") === null && !this.choiceTouched) {
      this.choose(choiceFrom(this.initial, this.projects ?? []));
      if (this.initial.agent === undefined) this.takeAgent();
      void this.loadSetup();
    }
    const saved = projectAt(this.addedProject, this.projects ?? []);
    if (saved) {
      this.addedProject = null;
      this.pickProject(saved.id);
    }
    const { place, req } = this;
    // The check names the project's home, so it comes first.
    if (!place) this.placeForm.follow(null);
    else if (!this.checking) this.placeForm.follow({ place: place.id, agent: req.agent, project: idHere(this.choice.project), place_project: this.project?.away?.project ?? null, repositories: this.placeRepositories(), extras: this.placeExtras, home_volume: this.check.home?.volume ?? null }, { name: req.name, task: req.headless_prompt });
    if (changed.has("catalog") && changed.get("catalog") !== undefined) {
      // A saved default agent the catalog does not offer falls back to the first.
      const first = this.catalog[0];
      if (first && this.initial.agent === undefined && !this.custom && !this.catalog.some((a) => a.name === this.req.agent)) {
        this.req = { ...this.req, agent: first.name, model: null };
      }
      this.applyAgentDefaults();
      if (this.initial.agent === undefined) this.takeAgent();
    }
  }

  private set(patch: Partial<NewAgentReq>): void {
    // A new model or mode changes the credentials that apply: the last answer is stale.
    const modeChanged = "headless_prompt" in patch && (patch.headless_prompt === null) !== (this.req.headless_prompt === null);
    if ("model" in patch || "sources" in patch || "own_env" in patch || modeChanged) this.markChecking();
    this.req = { ...this.req, ...patch };
    this.error = null;
    this.refresh(patch);
  }

  /** The project's setup, the keys and the core's check, after a change. */
  private refresh(patch?: Partial<NewAgentReq>): void {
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

  /** The answer of the core's check is one to the form as it is now: a click right after a change waits for it. */
  private async checked(): Promise<void> {
    if (this.checkTimer === null && this.checkedSeq === this.checkSeq) return;
    if (this.checkTimer !== null) clearTimeout(this.checkTimer);
    this.checkTimer = null;
    this.busy = true;
    try {
      await this.loadCheck();
    } finally {
      this.busy = false;
    }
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
        this.checkedSeq = seq;
        this.check = check;
        if (check.home || check.new_home) this.kept = { home: check.home, new_home: check.new_home, own_home: check.own_home };
        this.checking = false;
      }
    } catch (err) {
      clearTimeout(timer);
      // Create checks the same in the core.
      if (seq === this.checkSeq) {
        this.checkedSeq = seq;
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
    const id = idHere(this.choice.project);
    let setup: ProjectSetup | null = null;
    try {
      setup = id ? await projectSetupGet(id) : null;
    } catch (err) {
      console.warn(`nanosb: could not read the project's setup: ${toApiError(err).message}`);
    }
    if (seq !== this.setupSeq) return;
    // (Its last one here says nothing of a place.)
    if (setup?.sources && !this.choiceTouched && !this.project?.away) this.startAsBefore(setup.sources);
    const i = this.initial;
    if (this.picksTouched || i.skills !== undefined || i.mcp !== undefined || i.picks !== undefined) return;
    if (setup) {
      const picks = this.envRows.length > 0 ? knownPicks(this.envRows, setup.picks) : setup.picks;
      this.asBefore = true;
      this.set({ skills: setup.skills, mcp: setup.mcp, picks });
    } else if (this.asBefore) {
      this.asBefore = false;
      const none = { picked: [], excluded: [] };
      this.set({ skills: none, mcp: none, picks: none });
    }
  }

  private startAsBefore(last: Sources): void {
    this.starts = { ...this.starts, ...startsOf(last) };
    const next = choiceOf(this.project, last, this.choice);
    this.choose(this.place ? { ...next, kind: "repositories" } : next);
  }

  /** The chosen project, once the projects are known. */
  private get project(): Project | undefined {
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
    if (this.custom) this.image = this.req.image ?? "";
    this.req = { ...this.req, agent: name, model: null, image: null };
    if (name === CUSTOM) {
      // It has no task or permissions that the app knows of.
      this.setMode(false);
      this.req = { ...this.req, image: this.image, permissions: null };
      this.interactivePermissions = null;
    }
    this.typingModel = false;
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
    // A dialog or drawer opened from the sheet handles its own keys.
    if (e.composedPath().some((n) => n instanceof Element && (n.localName === "nsb-dialog" || n.localName === "nsb-sheet"))) return;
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

  /** Lands after: one of the times, none, or an own one. */
  private setLands(value: string): void {
    if (value === LANDS_OWN) {
      this.time ??= timeParts(this.req.timeout_secs ?? 3600);
      return;
    }
    this.time = null;
    this.set({ timeout_secs: landsAfter(value) });
  }

  /** What is typed as the own time; the request takes it once it is one. */
  private setTime(part: Partial<{ hours: string; minutes: string }>): void {
    this.time = { ...(this.time ?? { hours: "", minutes: "" }), ...part };
    const secs = ownTime(this.time);
    if (secs !== null) this.set({ timeout_secs: secs });
  }

  private timeError(): string {
    if (this.time === null) return "";
    const secs = ownTime(this.time);
    return secs === null ? "Type hours, minutes, or both" : problem(String(secs), RULES.timeoutIn(1));
  }

  /** Only for this sandbox: the request has the names, for the check of what the agent needs. */
  private setOwn(own: readonly OwnVar[]): void {
    this.own = own.length > 0 ? own : NO_ROWS;
    const names = filled(this.own).flatMap((v) => (v.name !== "" && v.value !== "" ? [v.name] : []));
    if (names.join() === this.req.own_env.join()) this.error = null;
    else this.set({ own_env: names });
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

  /**
   * Mode: Headless sends no permission level (the runtime allows everything
   * there) and keeps the Interactive choice, which comes back with Interactive.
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
    const detail: KeptForm = { ...this.req, own: filled(this.own), permissions: headless ? this.interactivePermissions : this.req.permissions };
    this.dispatchEvent(new CustomEvent<KeptForm>("nsb-keep-sheet", { detail, bubbles: true, composed: true }));
  }

  /** Open Provider keys: Settings replaces the sheet, so its form is kept for the next New sandbox. */
  private openProviderKeys(): void {
    this.keepForSettings();
    openSettings("keys");
  }

  /** The place it will run in; null: this computer. A project says it; one that is gone or off is no longer picked. */
  private get place(): AddOnPlace | null {
    const at = this.placed ? (this.placed.away?.place ?? HERE) : this.runsOn;
    return this.places.find((p) => p.id === at && p.off === null) ?? null;
  }

  /** The chosen project, when it says where its sandboxes run: where a place has projects of its own. */
  private get placed(): Project | undefined {
    return this.project?.away || this.places.some((p) => p.projects) ? this.project : undefined;
  }

  /** Why the chosen project can't be launched where it is, or null. */
  private get awayOff(): string | null {
    return this.project?.away?.off ?? null;
  }

  /** What is wrong for a create in `place`, but for what stands under a field of its own. */
  private placeError(): string | null {
    return this.placeForm.error ?? this.placeForm.form?.problem ?? null;
  }

  /** The listed repositories, as a place gets them. */
  private placeRepositories(): AddOnListed[] {
    const known = this.placeForm.repositories;
    // One from a launch here may be a branch that the place doesn't have.
    const start = (address: string) => (known[address]?.branches.includes(this.starts[address]) ? this.starts[address] : null);
    return this.choice.repositories.map((s) => ({ address: s.value, ticked: s.ticked && !this.placeForm.onlyHere(s.value), branch: start(s.value) }));
  }

  /** Why a ticked repository can't go along, or null. */
  private repositoryProblem(): string | null {
    // An image of the user's own gets none.
    if (this.custom) return null;
    const known = this.placeForm.repositories;
    for (const { address } of this.placeRepositories().filter((r) => r.ticked)) {
      const facts = known[address];
      if (!facts) return `${repositoryName(address)}: not checked yet.`;
      if (facts.problem !== null) return `${repositoryName(address)}: ${facts.problem}`;
    }
    return null;
  }

  /** What keeps Launch off for a place: the form says it already, and it is not a field that is wrong. */
  private placeStop(): string | null {
    return this.repositoryProblem() ?? this.placeError();
  }

  /** What is wrong with the fields for a place, as a click on Launch says it. */
  private placeProblem(): string | null {
    const { form } = this.placeForm;
    const field = form?.fields.find((f) => f.problem !== null);
    const task = this.placeForm.value("task");
    if (this.placeAlone && (typeof task !== "string" || task.trim() === "")) return `Task: ${NO_TASK}`;
    if (this.placeForm.takesVariables && rowsError(this.own) !== "") return `Only for this sandbox: ${rowsError(this.own)}`;
    const extra = Object.entries(this.placeForm.extrasProblem)[0];
    if (extra) return `${extra[0]}: ${extra[1]}`;
    return field ? `${field.label}: ${field.problem}` : null;
  }

  /** Make it in `place`. It goes on when the sheet is closed; its end is then notified. */
  private async createIn(place: AddOnPlace): Promise<void> {
    if (this.busy || this.checking || this.awayOff !== null || this.placeForm.asking || this.placeForm.form === null || this.placeStop() !== null) return;
    if (this.placeProblem() !== null) return this.showWrong();
    this.busy = true;
    this.error = null;
    // (Another one can be chosen while it is made.)
    const project = this.placed?.away?.place === place.id ? this.placed.id : null;
    try {
      const sandbox = await this.placeForm.create(place.name, this.placeForm.takesVariables ? Object.fromEntries(filled(this.own).map((v) => [v.name, v.value])) : {});
      notify({ tone: "success", title: `The new sandbox is in ${place.name}`, source: "addon" });
      this.dispatchEvent(new CustomEvent("nsb-created-away", { detail: { place: place.id, sandbox, project }, bubbles: true, composed: true }));
    } catch (err) {
      if (this.isConnected) this.error = errorText(err);
      else notifyError(`Could not create the sandbox in ${place.name}`, err, { source: "addon" });
    } finally {
      this.busy = false;
    }
  }

  private renderRunsOn() {
    const project = this.placed;
    if (this.places.length === 0 && !project?.away) return nothing;
    const at = project?.away;
    if (project) {
      // It is a fact then, no choice.
      return html`<label>Runs on</label>
        <div id="runs-on" class="at">${whereIcon(at ? "cloud" : "laptop", "")}<span>${at?.name ?? thisComputer()}</span></div>
        <p class="help">Set by the project ${project.name}.</p>`;
    }
    return html`${this.lab("Runs on", "runs-on")}
        <nsb-segmented
          pills
          id="runs-on"
          label="Runs on"
          .options=${runsOnOptions(this.places)}
          .value=${this.place?.id ?? HERE}
          ?disabled=${this.busy}
          @change=${(e: Event) => {
            this.takeTyped();
            this.runsOn = eventValue(e);
            this.placeExtras = [];
            this.error = null;
            // A folder of this computer is nowhere else.
            this.choose(this.place ? { ...this.choice, kind: "repositories" } : this.choice);
            this.keepMode();
          }}
        ></nsb-segmented>
        ${this.places.filter((p) => p.off !== null).map((p) => html`<p class="help">${p.name}: ${p.off}</p>`)}`;
  }

  /** What was typed for a sandbox in a place stays when it is to run elsewhere: its name, its mode and its task. */
  private takeTyped(): void {
    if (!this.place) return;
    const [name, task] = [this.placeForm.value("name"), this.placeForm.value("task")];
    const alone = this.placeAlone;
    // (Without an answer of the place nothing was typed there yet.)
    if (this.placeForm.form === null) return;
    this.setMode(alone);
    this.set({ name: typeof name === "string" ? optional(name) : null, ...(alone ? { headless_prompt: typeof task === "string" ? task : "" } : {}) });
  }

  /** The mode goes along into a place. */
  private keepMode(): void {
    if (this.place) this.alone = this.req.headless_prompt !== null;
  }

  /** The agent works alone in the place: a task is typed there, or about to be. */
  private get placeAlone(): boolean {
    const task = this.placeForm.value("task");
    return (this.alone || (typeof task === "string" && task !== "")) && !!this.placeForm.form?.fields.some((f) => f.id === "task");
  }

  /** Mode, then the task or the permissions, where the place asks for a task. */
  private renderPlaceRun(fields: readonly AddOnField[]) {
    const task = fields.find((f) => f.id === "task");
    const permissions = fields.find((f) => f.id === "permissions");
    if (!task) return permissions ? this.renderPlaceField(permissions) : nothing;
    const alone = this.placeAlone;
    return html`${this.renderMode(alone, (is) => {
      this.alone = is;
      if (!is && this.placeForm.value("task")) this.placeForm.set("task", "");
    })}
    ${alone ? this.renderPlaceField(task) : permissions ? this.renderPlaceField(permissions) : nothing}`;
  }

  private renderPlaceField(f: AddOnField) {
    const value = this.placeForm.value(f.id);
    const set = (e: Event, typing = false) => this.placeForm.set(f.id, eventValue(e), typing);
    const text = typeof value === "string" ? value : "";
    const id = `place-${f.id}`;
    // An empty field isn't wrong until Launch was clicked.
    const empty = text.trim() === "";
    const problem = f.id === "task" && empty && this.placeAlone ? NO_TASK : f.problem;
    const wrong = problem !== null && (this.tried || !empty);
    const error = wrong && !this.placeForm.asking ? problem : "";
    const help = wrong && this.placeForm.asking ? "Checking…" : (f.help ?? "");
    if (f.id === "model" && f.kind === "text") return this.renderModel(text, (model) => this.placeForm.set(f.id, model ?? "", this.typingModel), error || help);
    switch (f.kind) {
      case "choice":
        if (PILL_FIELDS.includes(f.id)) {
          return html`${this.lab(f.label, id)}<nsb-segmented pills id=${id} label=${f.label} .options=${f.choices} .value=${live(text)} ?disabled=${this.busy} @change=${set}></nsb-segmented>
            ${error ? html`<p class="help err">${error}</p>` : f.link ? this.renderLinked(help, f.link) : help ? html`<p class="help">${help}</p>` : nothing}`;
        }
        return html`${this.lab(f.label, id)}<nsb-select id=${id} label=${f.label} .options=${f.choices} .value=${text} help=${f.link ? nothing : help} .error=${error} ?disabled=${this.busy} @change=${set}></nsb-select>
          ${f.link ? this.renderLinked(help, f.link) : nothing}`;
      case "text":
        // free text: the place checks it and answers with its `problem`.
        return html`${this.lab(f.label, id)}<nsb-text-field id=${id} mono label=${f.label} placeholder=${PLACEHOLDERS[f.id] ?? nothing} .value=${live(text)} help=${help} .error=${error} ?disabled=${this.busy} @input=${(e: Event) => set(e, true)}></nsb-text-field>
          ${f.id === "image" ? html`<nsb-image-check .place=${this.place ?? null} .image=${text}></nsb-image-check>` : nothing}`;
      case "lines":
        // free text: as above, with more lines.
        return html`${this.lab(f.label, id)}<nsb-text-field id=${id} multiline label=${f.label} placeholder=${PLACEHOLDERS[f.id] ?? nothing} .value=${live(text)} help=${help} .error=${error} ?disabled=${this.busy} @input=${(e: Event) => set(e, true)}></nsb-text-field>`;
      case "switch":
        return html`${this.lab(f.label, id)}<nsb-switch id=${id} label=${f.label} .checked=${live(value === true)} ?disabled=${this.busy} @change=${(e: Event) => this.placeForm.set(f.id, (e.currentTarget as NsbSwitch).checked)}></nsb-switch>
          ${f.problem ? html`<p class="help err">${f.problem}</p>` : f.help ? html`<p class="help">${f.help}</p>` : nothing}`;
    }
  }

  /** A time of one's own in a place, as this computer's: hours and minutes beside each other, what is wrong below. */
  private renderPlaceTime(fields: readonly AddOnField[]) {
    const parts = fields.filter((f) => f.id === "hours" || f.id === "minutes");
    if (parts.length === 0) return nothing;
    const wrong = parts.find((f) => f.problem !== null)?.problem;
    return html`<div class="time">
        ${repeat(
          parts,
          (f) => f.id,
          // free text: the place checks the two together and answers with the `problem` below.
          (f) => html`<nsb-text-field id=${`place-${f.id}`} type="number" min="0" label=${f.label} .value=${live(String(this.placeForm.value(f.id) ?? ""))} ?disabled=${this.busy} @input=${(e: Event) => this.placeForm.set(f.id, eventValue(e), true)}><span slot="suffix">${f.id}</span></nsb-text-field>`
        )}
      </div>
      ${wrong && !this.placeForm.asking ? html`<p class="help err" role="alert">${wrong}</p>` : nothing}`;
  }

  private renderPlaceFields(fields: readonly AddOnField[]) {
    return repeat(fields, (f) => f.id, (f) => this.renderPlaceField(f));
  }

  /** The chosen project is in a place that can't be used now. */
  private renderAwayOff(why: string) {
    return this.group("project", "", html`<div class="form">${this.renderProjectPick()}${this.renderName()}${this.renderRunsOn()}<p class="help err" role="alert">${why}</p></div>`);
  }

  /** The form for a sandbox in a place: the fields it asks for, where the other one has them. */
  private renderPlaceForm() {
    const { form } = this.placeForm;
    const stays = staysText(form?.stays ?? []);
    const fields = form?.fields ?? [];
    const only = (...ids: string[]) => this.renderPlaceFields(ids.flatMap((id) => fields.filter((f) => f.id === id)));
    const gets = this.placeForm.gets(this.place?.library);
    return html`${this.group("project", "", html`<div class="form">${this.renderProjectPick()}${only("name")}${this.renderRunsOn()}${this.custom ? html`<p class="help">A custom image gets no Git repositories, skills or other entries of ${this.place?.name}.</p>` : this.renderPlaceSources()}${stays ? html`<p class="help stays" role="note">${stays}</p>` : nothing}${only("branch")}</div>`)}
    ${this.group("place", "", html`<div class="form">
        <label>Agent</label>${this.renderAgents()}
        ${form ? html`${only("image", "model")}${this.renderPlaceRun(fields)}${only("home", "home_volume", "home_name")}${this.renderPlaceVolumes()}${only("size", "time")}${this.renderPlaceTime(fields)}${this.renderPlaceFields(fields.filter((f) => !KNOWN_FIELDS.includes(f.id)))}` : this.placeForm.asking || this.checking ? html`<p class="help">Checking…</p>` : nothing}
      </div>`)}
    ${gets.length > 0
      ? this.group(
          "gets",
          "What it gets",
          html`<nsb-gets .groups=${gets} ?disabled=${this.busy} @nsb-gets=${this.onPlaceGets}></nsb-gets>
            <nsb-place-entry-dialog
              @change=${(e: Event) => e.stopPropagation()}
              @input=${(e: Event) => e.stopPropagation()}
              @nsb-place-saved=${(e: CustomEvent<PlaceSavedDetail>) => this.placeForm.made(e.detail.ids)}
            ></nsb-place-entry-dialog>`
        )
      : nothing}
    ${this.placeForm.takesVariables ? this.renderOwn() : nothing}
    ${this.group("notes", "", html`${form?.notes.map((n) => html`<p class="help">${n}</p>`)}<p class="help">This computer's secrets, sign-ins, skills and MCP servers are not sent there.</p>`)}`;
  }

  private readonly onPlaceGets = (e: CustomEvent<GetsEvent>): void => {
    const done = e.detail;
    const { place } = this;
    if (place && (done.do === "new" || done.do === "upload")) {
      return this.renderRoot.querySelector<NsbPlaceEntryDialog>("nsb-place-entry-dialog")!.openFor(place, done.kind, this.project?.away?.project ?? "");
    }
    this.placeForm.pick(done);
  };

  /** What it costs: the amount that it starts with stands out. */
  private renderCost() {
    const { cost } = this.placeForm.form ?? {};
    const amount = /^\S*\d\S*( [A-Z]{3}\b)?/.exec(cost ?? "")?.[0] ?? "";
    return cost ? html`<small><b>${amount}</b>${cost.slice(amount.length)}</small>` : html`<small></small>`;
  }

  private renderPlaceVolumes() {
    const { volumes, extrasProblem } = this.placeForm;
    if (volumes === null || volumes.length === 0) return nothing;
    return html`<nsb-launch-volumes
      .volumes=${volumes}
      .extras=${this.placeExtras}
      .problems=${extrasProblem}
      ?disabled=${this.busy}
      @nsb-extras=${(e: CustomEvent<ExtraVolume[]>) => {
        this.placeExtras = e.detail;
        this.requestUpdate();
      }}
    ></nsb-launch-volumes>`;
  }

  /** Open the place's page to give it access to a repository, which is looked at again after that. */
  private async give(address: string): Promise<void> {
    const link = this.placeForm.repositories[address]?.give;
    if (!link) return;
    try {
      await addonChoose(link.item);
      this.giving = true;
    } catch (err) {
      this.error = errorText(err);
    }
  }

  private readonly onFocus = () => {
    if (!this.giving) return;
    this.giving = false;
    this.placeForm.again();
  };

  /** A field's line with a page of the place that says more. */
  private renderLinked(help: string, link: AddOnLink) {
    const open = () => addonChoose(link.item).catch((err: unknown) => (this.error = errorText(err)));
    return html`<p class="help">${help} <button class="more" @click=${() => void open()}>${link.label}</button></p>`;
  }

  /** Pages of the place's web app that help with what is wrong. */
  private renderPlaceLinks() {
    const { links } = this.placeForm;
    if (links.length === 0) return nothing;
    const open = (item: string) => addonChoose(item).catch((err: unknown) => (this.error = errorText(err)));
    return html`<div class="links">${links.map((l) => html`<nsb-button size="sm" @click=${() => void open(l.item)}>${l.label}</nsb-button>`)}</div>`;
  }

  private launchLabel(copies: boolean): string {
    return this.busy ? "Launching…" : copies ? "Launch with a copy" : "Launch";
  }

  /** The buttons and what is wrong, for a sandbox in `place`. */
  private renderPlaceFoot(place: AddOnPlace) {
    const wrong = this.error ?? (this.placeForm.asking ? null : this.placeError());
    const off = this.busy || this.checking || this.placeForm.asking || this.placeForm.form === null || this.placeStop() !== null;
    const known = this.placeForm.repositories;
    const said = this.tried && !this.placeForm.asking ? this.placeProblem() : null;
    const bad = this.repositoriesWrong(this.placeRepositories().filter((r) => r.ticked && known[r.address]?.problem).length);
    return html`${wrong ? html`<div class="error" role="alert">${wrong}</div>` : nothing}
      ${this.renderPlaceLinks()}
      ${this.busy ? html`<div class="doing" role="status">${this.placeForm.progress || "Launching…"} You can close this: it goes on.</div>` : nothing}
      <footer>
        ${bad || said ? html`<small class="err" role="status">${bad || said}</small>` : this.renderCost()}
        <button class="btn" @click=${() => this.close()}>${this.busy ? "Close" : "Cancel"}</button>
        <button class="btn primary" ?disabled=${off} title=${this.placeStop() ?? nothing} @click=${() => void this.createIn(place)}>${this.launchLabel(this.placeForm.form?.copies === true)}</button>
      </footer>`;
  }

  /** Say what is wrong at each field, also at the ones that nobody has left yet, and go to the first. */
  private async showWrong(): Promise<void> {
    this.tried = true;
    await this.updateComplete;
    const fields = [...this.renderRoot.querySelectorAll<NsbTextField | NsbCombobox>("nsb-text-field, nsb-combobox")];
    const wrong = fields.filter((f) => !f.reportValidity() || !!f.error);
    wrong[0]?.focus();
  }

  /** Create the agent; on success the sheet's owner closes it. */
  async submit(): Promise<void> {
    if (this.awayOff !== null) return;
    if (this.place) return this.createIn(this.place);
    if (this.busy || this.checking || filesBlock(this.files, this.req.headless_prompt === null) !== null) return;
    await this.checked();
    if (this.blockers().length > 0 || this.wrongRepositories().length > 0) return;
    if (this.fieldErrors().length > 0) return this.showWrong();
    this.busy = true;
    this.error = null;
    try {
      if (!(await this.copyFirst())) return;
      const req = this.req;
      const paneId = await agentCreate(req, filled(this.own));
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

  private renderAgents() {
    return html`<div class="agents" role="radiogroup" aria-label="Agent">
      ${this.catalog.map(
        (a) => html`<button
          class="ag ${a.name === this.req.agent ? "on" : ""}"
          role="radio"
          aria-checked=${a.name === this.req.agent}
          @click=${() => this.chooseAgent(a.name)}
        >
          <nsb-agent-icon agent=${a.name}></nsb-agent-icon><b>${a.label}</b>
        </button>`
      )}
      <button class="ag ${this.custom ? "on" : ""}" role="radio" aria-checked=${this.custom} @click=${() => this.chooseAgent(CUSTOM)}><span class="box">${barIcon("box")}</span><b>Custom image</b></button>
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
    this.takeTyped();
    this.choiceTouched = false;
    this.kept = {};
    this.req = { ...this.req, home_name: null, home_other: null };
    this.placeExtras = [];
    this.error = null;
    const project = projectAt(value, this.projects ?? []);
    // Without a project it stays where the last one was.
    if (!project && this.placed) this.runsOn = this.placed.away?.place ?? HERE;
    const next = choiceOf(project, null, this.choice);
    this.choose(next);
    if (this.place) this.choose({ ...next, kind: "repositories" });
    this.keepMode();
    this.takeAgent();
    void this.loadSetup();
  }

  /** The agent or the image that the project was given; without one, the agent from before its image. */
  private takeAgent(): void {
    const { away, image } = this.project ?? {};
    const agent = away ? away.agent : image ? CUSTOM : null;
    const before = this.agentBefore;
    if (agent === CUSTOM) {
      if (!this.custom) this.agentBefore = this.req.agent;
      // (A place fills in the image of its project itself.)
      if (!away) this.image = image ?? "";
      this.req = { ...this.req, image: this.image };
      this.chooseAgent(CUSTOM);
      return;
    }
    this.agentBefore = null;
    if (!agent && before !== null && this.custom) return this.chooseAgent(before);
    if (agent && agent !== this.req.agent && this.catalog.some((a) => a.name === agent)) this.chooseAgent(agent);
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
      .places=${this.places}
      .place=${this.place?.id ?? HERE}
      @nsb-close=${(e: Event) => {
        // Not the sheet's own.
        e.stopPropagation();
        this.addingProject = false;
      }}
      @nsb-project-saved=${(e: CustomEvent<SavedProject>) => {
        e.stopPropagation();
        this.addingProject = false;
        this.addedProject = e.detail.id;
        this.projects = joinProjects(e.detail.projects, this.places);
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
          .options=${projectOptions(this.projects ?? [], this.places.length > 0)}
          .value=${live(this.project?.id ?? "")}
          ?disabled=${this.busy}
          @change=${(e: Event) => this.pickProject(eventValue(e))}
        ></nsb-select>`;
  }

  private renderSourceList(kind: SourceKind, items: readonly Source[], known: (address: string) => Known, chips?: Readonly<Record<string, RepositoryChip>>) {
    const facts = (s: Source): SourceFacts => {
      const at = known(s.value);
      const branches = at?.branches ?? [];
      const start = branches.includes(this.starts[s.value]) ? this.starts[s.value] : (at?.base ?? null);
      // One with a copy on this computer starts from that.
      return { branches, start, problem: chips || s.copy === null || isHere(s.value) ? (at?.problem ?? null) : null, give: at?.give != null };
    };
    return html`<nsb-source-list
        id=${kind}
        pick
        .kind=${kind}
        .items=${items}
        .from=${this.projectLabel()}
        .chips=${chips ?? {}}
        .facts=${kind === "repositories" ? Object.fromEntries(items.map((s) => [s.value, facts(s)])) : {}}
        ?check=${chips === undefined}
        ?disabled=${this.busy}
        @nsb-source-tick=${(e: CustomEvent<SourceTick>) => this.change(tick(this.choice, e.detail.value, e.detail.on))}
        @nsb-source-add=${(e: CustomEvent<Source>) => this.change(add(this.choice, e.detail))}
        @nsb-source-drop=${(e: CustomEvent<string>) => this.change(drop(this.choice, e.detail))}
        @nsb-source-start=${(e: CustomEvent<SourceStart>) => {
          this.starts = { ...this.starts, [e.detail.value]: e.detail.branch };
          this.change(this.choice);
        }}
        @nsb-source-give=${(e: CustomEvent<string>) => void this.give(e.detail)}
        @nsb-source-again=${(e: CustomEvent<string>) => (chips ? this.placeForm.again() : lookAt([e.detail], true))}
      ></nsb-source-list>`;
  }

  /** Works with: folders or Git repositories, one or more or none of them. */
  private renderSources() {
    const { choice } = this;
    const others = choice.kind === "folders" ? ticked(choice).map((s) => ({ name: s.name, who: workingIn(this.sandboxes, s.value) })).filter((o) => o.who.length > 0) : [];
    return html`${this.lab("Works with", "works-with")}
      <nsb-segmented
        pills
        id="works-with"
        label="Works with"
        .options=${WORKS_WITH}
        .value=${choice.kind}
        ?disabled=${this.busy}
        @change=${(e: Event) => this.change({ ...choice, kind: eventValue(e) as SourceKind })}
      ></nsb-segmented>
      <p class="help sources">${helpOf(choice.kind)}</p>
      ${this.renderSourceList(choice.kind, choice[choice.kind], repositoryLook)}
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

  /** The Git repositories for a place: who can read each one there, and the branch to start from. */
  private renderPlaceSources() {
    const { choice, placeForm } = this;
    const known = placeForm.repositories;
    const chips = Object.fromEntries(Object.entries(known).flatMap(([address, { access }]) => (access ? [[address, ACCESS_CHIPS[access]]] : [])));
    const items = choice.repositories.map((s) => (placeForm.onlyHere(s.value) ? { ...s, ticked: false, off: "Only on this computer, so it can't be used there" } : s));
    const chosen = items.filter((s) => s.ticked);
    const checking = chosen.filter((s) => !known[s.value]);
    return html`${this.lab("Git repositories", "repositories")}
      <p class="help sources">${placeForm.most > 1 ? helpOf("repositories") : "The sandbox gets its own copy and branch of it. Choose one, or none to start empty."}</p>
      ${this.renderSourceList("repositories", items, (address) => known[address], chips)}
      ${placeForm.asking && checking.length > 0 ? html`<p class="help" role="status">Checking ${checking.map((s) => s.name).join(", ")}…</p>` : nothing}`;
  }

  /** The branch of its clone (Git repo). */
  private renderBranch() {
    return html`${this.lab("Name of the new branch", "branch")}
      <nsb-text-field
        id="branch"
        mono
        label="Name of the new branch"
        placeholder=${BRANCH_PLACEHOLDER}
        ${fieldRules(RULES.branch)}
        .error=${checkText(this.check.errors, "branch")}
        help=${checkText(this.check.notes, "branch") || (ticked(this.choice).length > 1 ? "Optional. It is the same in each repository. Without one it is named after the sandbox." : "Optional. Without one it is named after the sandbox.")}
        .value=${this.req.branch ?? ""}
        @change=${(e: Event) => this.set({ branch: optional(eventValue(e)) })}
      ></nsb-text-field>`;
  }

  /** A group of the form, with a title or (as "") only its fields' labels. */
  private group(key: string, title: string, body: unknown) {
    if (title === "") return html`<section class="grp ${key}">${body}</section>`;
    return html`<section class="grp ${key}" aria-labelledby="sec-${key}"><h4 id="sec-${key}">${title}</h4>${body}</section>`;
  }

  /** The model: the agent's default, one that is known for it, or any other by its name. */
  private renderModel(value: string, onPick: (model: string | null) => void, help = "") {
    const models = this.option()?.models ?? [];
    const typing = this.typingModel || (value !== "" && !models.includes(value));
    return html`${this.lab("Model", "model")}
      <nsb-select
        id="model"
        label="Model"
        .options=${modelOptions(models)}
        .value=${live(typing ? OTHER_MODEL : value || AGENT_DEFAULT)}
        ?disabled=${this.busy}
        @change=${(e: Event) => {
          const picked = eventValue(e);
          this.typingModel = picked === OTHER_MODEL;
          onPick(picked === OTHER_MODEL || picked === AGENT_DEFAULT ? null : picked);
        }}
      ></nsb-select>
      ${typing
        ? html`<nsb-text-field
            id="model-name"
            mono
            label="Name of the model"
            placeholder="its name, as the agent knows it"
            ${fieldRules(RULES.model)}
            .value=${live(value)}
            ?disabled=${this.busy}
            @input=${(e: Event) => {
              this.typingModel = true;
              onPick(optional(eventValue(e)));
            }}
          ></nsb-text-field>`
        : nothing}
      ${help ? html`<p class="help">${help}</p>` : nothing}`;
  }

  /** Agent (the cards), then Model, or the image of the user's own. */
  private renderAgentGroup() {
    const more = this.custom ? this.renderImage() : this.renderModel(this.req.model ?? "", (model) => this.set({ model }));
    return this.group("agent", "", html`<div class="form"><label>Agent</label>${this.renderAgents()} ${more}</div>`);
  }

  private renderImage() {
    const image = this.req.image ?? "";
    return html`${this.lab("Image", "image")}
      <nsb-text-field
        id="image"
        mono
        label="Image"
        placeholder=${IMAGE_PLACEHOLDER}
        ${fieldRules(RULES.imageRef)}
        help="You get a terminal in it. A private image needs a login for its registry, under Images."
        .value=${live(image)}
        ?disabled=${this.busy}
        @input=${(e: Event) => this.set({ image: eventValue(e).trim() })}
      ></nsb-text-field>`;
  }

  /** Project, and what the agent works with. */
  private renderProjectGroup() {
    return this.group(
      "project",
      "",
      html`<div class="form">
        ${this.renderProjectPick()} ${this.renderName()} ${this.renderRunsOn()} ${this.renderSources()}
        ${this.req.project_mode === "git" ? this.renderBranch() : nothing}
      </div>`
    );
  }

  private renderName() {
    return html`${this.lab("Name", "name")}
        <nsb-text-field
          id="name"
          mono
          label="Name"
          placeholder=${NAME_PLACEHOLDER}
          ${fieldRules(RULES.name)}
          .error=${checkText(this.check.errors, "name")}
          .value=${this.req.name ?? ""}
          @input=${(e: Event) => this.set({ name: optional(eventValue(e)) })}
        ></nsb-text-field>`;
  }

  private renderMode(alone: boolean, onPick: (alone: boolean) => void) {
    return html`${this.lab("Mode", "mode")}
      <nsb-segmented pills id="mode" label="Mode" .options=${MODES} .value=${live(alone ? "headless" : "interactive")} ?disabled=${this.busy} @change=${(e: Event) => onPick(eventValue(e) === "headless")}></nsb-segmented>
      <p class="help mode">${alone ? NON_INTERACTIVE_HELP : INTERACTIVE_HELP}</p>`;
  }

  /** Keep the files?, and in which volume. */
  private renderKeep(keep: boolean) {
    return html`${this.lab("Keep the files?", "keep")}
      <nsb-segmented pills id="keep" label="Keep the files?" .options=${KEEP_OPTIONS} .value=${live(keep ? "yes" : "no")} @change=${(e: Event) => this.set({ home_volume: eventValue(e) === "no" ? "off" : "copy" })}></nsb-segmented>
      <p class="help keep">${keepHelp(keep, this.req.agent)}</p>
      ${keep ? this.renderKeptIn() : nothing}`;
  }

  /** The volume that keeps the files: which one, where there is a choice, and the name of one that is made. */
  private renderKeptIn() {
    const choices = homeChoices(this.volumeRows, this.kept.own_home, this.req.extra_volumes);
    const gone = !this.checking && !this.kept.new_home ? checkText(this.check.errors, "home") : "";
    // Until the first check it is not known whether the project has one.
    const known = this.kept.own_home ?? this.kept.new_home;
    return html`${(known && choices.length > 1) || this.req.home_other !== null
        ? html`${this.lab("Volume", "home-volume")}
            <nsb-select id="home-volume" label="Volume" .options=${choices} .value=${homeChoice(this.req.home_other)} .error=${gone} ?disabled=${this.busy} @change=${(e: Event) => this.pickHome(eventValue(e))}></nsb-select>`
        : nothing}
      ${this.renderHomeName()}`;
  }

  private pickHome(value: string): void {
    // What the last one was says nothing of this one.
    this.kept = { own_home: this.kept.own_home };
    this.markChecking();
    this.set({ home_other: homeOther(value), home_name: null });
  }

  private renderHomeName() {
    const { new_home } = this.kept;
    if (!new_home) return this.kept.home ? html`<p class="help kept-in">${keptInHelp(this.kept)}</p>` : nothing;
    return html`${this.lab("Name of the volume", "home-name")}
      <nsb-text-field
        id="home-name"
        mono
        label="Name of the volume"
        ${fieldRules(RULES.name)}
        .error=${this.homeError()}
        .value=${live(this.req.home_name ?? new_home)}
        ?disabled=${this.busy}
        @input=${(e: Event) => this.set({ home_name: eventValue(e) })}
      ></nsb-text-field>`;
  }

  /** What is wrong with the name of the volume that is made. */
  private homeError(): string {
    const typed = this.req.home_name;
    if (this.keeps() && this.req.home_volume !== "off" && !this.kept.new_home) return checkText(this.check.errors, "home");
    if (typed === null || !this.kept.new_home || !this.keeps() || this.req.home_volume === "off") return "";
    return typed.trim() === "" ? "Type a name" : problem(typed, RULES.name) || checkText(this.check.errors, "home");
  }

  /** The next sandbox can find the files of this one: only one with a project, a folder or a repository has a next one. */
  private keeps(): boolean {
    return !this.custom && (this.choice.project !== null || ticked(this.choice).length === 1);
  }

  private renderVolumes() {
    const extras = this.req.extra_volumes;
    return html`<nsb-launch-volumes
      .volumes=${this.volumes.filter((v) => v.value !== this.kept.home?.volume)}
      .extras=${extras}
      .problems=${extraProblems(this.check.errors, extras)}
      ?disabled=${this.busy}
      @nsb-extras=${(e: CustomEvent<ExtraVolume[]>) => this.set({ extra_volumes: e.detail })}
    ></nsb-launch-volumes>`;
  }

  /** Mode, then the Task (alone) or the Permissions (with someone there). */
  private renderRunGroup() {
    const r = this.req;
    const headless = r.headless_prompt !== null;
    // What runs in an image of one's own is not the app's to tell.
    if (this.custom) return this.volumes.length > 0 || r.extra_volumes.length > 0 ? this.group("run", "", this.renderVolumes()) : nothing;
    return this.group(
      "run",
      "",
      html`<div class="form">
        ${this.renderMode(headless, (alone) => this.setMode(alone))}
        ${headless
          ? html`${this.lab("Task", "prompt")}
              <nsb-text-field
                id="prompt"
                multiline
                label="Task"
                placeholder=${TASK_PLACEHOLDER}
                ${fieldRules(RULES.prompt)}
                .value=${r.headless_prompt ?? ""}
                @change=${(e: Event) => this.set({ headless_prompt: eventValue(e) })}
              ></nsb-text-field>`
          : html`${this.lab("Permissions", "permissions")}
              <nsb-segmented
                pills
                id="permissions"
                label="Permissions"
                .options=${permissionOptions()}
                .value=${r.permissions ?? "default"}
                @change=${(e: Event) => this.set({ permissions: eventValue(e) === "default" ? null : eventValue(e) })}
              ></nsb-segmented>
              <p class="help permissions">${permissionHelp(r.permissions)}</p>`}
        ${this.keeps() ? this.renderKeep(r.home_volume !== "off") : nothing}
        ${this.renderVolumes()}
      </div>`
    );
  }

  /**
   * Size (Small, Standard, Large) and Lands after. What a size has is in
   * the docs, not here. A saved size with other numbers is kept, by its name in
   * the line under the choice, until one is picked.
   */
  private renderResourcesGroup() {
    const size = sizeName(this.req.cpus, this.req.memory_mb);
    const notes = [this.memoryNote, checkText(this.check.notes, "cpus"), checkText(this.check.notes, "memory")].filter((n) => n !== "");
    const { time } = this;
    const field = (part: "hours" | "minutes") =>
      // free text: both numbers together are the time, checked by `timeError`.
      html`<nsb-text-field class=${part} type="number" min="0" label=${part === "hours" ? "Hours" : "Minutes"} .value=${live(time?.[part] ?? "")} @input=${(e: Event) => this.setTime({ [part]: eventValue(e) })}><span slot="suffix">${part}</span></nsb-text-field>`;
    return this.group(
      "resources",
      "",
      html`<div class="form">
          ${this.lab("Size", "size")}
          <nsb-segmented pills id="size" label="Size" .options=${sizeOptions(hostLimits())} .value=${live(size)} @change=${(e: Event) => this.setSize(eventValue(e))}></nsb-segmented>
          ${this.tooBig() ? html`<p class="help size err" role="alert">${TOO_BIG}</p>` : html`<p class="help size">${sizeHelp(size)}</p>`}
          ${notes.map((n) => html`<p class="help note">${n}</p>`)}
          ${this.lab("Lands after", "lands")}
          <nsb-segmented pills id="lands" label="Lands after" .options=${landsOptions()} .value=${live(time ? LANDS_OWN : landsValue(this.req.timeout_secs))} @change=${(e: Event) => this.setLands(eventValue(e))}></nsb-segmented>
          ${time ? html`<div class="time">${field("hours")}${field("minutes")}</div>${this.timeError() ? html`<p class="help err" role="alert">${this.timeError()}</p>` : nothing}` : nothing}
        </div>`
    );
  }

  /** Only for this sandbox: variables that are in no store. Lines of an env file can be pasted into a name. */
  private renderOwn() {
    const { own } = this;
    const name = this.option()?.providers[0]?.key ?? "NAME";
    const edit = (i: number, part: Partial<OwnVar>) => this.setOwn(own.map((v, n) => (n === i ? { ...v, ...part } : v)));
    const paste = (e: ClipboardEvent, i: number) => {
      const lines = envLines(e.clipboardData?.getData("text") ?? "");
      if (lines.length === 0) return;
      e.preventDefault();
      this.setOwn(withPasted(own, i, lines));
    };
    // A value that is missing keeps Launch off, but isn't wrong while the name was just typed.
    const nameError = (i: number) => (own[i].name === "" && own[i].value === "" ? "" : rowNameError(own, i));
    const valueError = (v: OwnVar) => (v.value === "" ? "" : rowValueError(v));
    return this.group(
      "own",
      "Only for this sandbox",
      html`<p class="help">Kept encrypted until you delete the sandbox. Lines of a .env file can be pasted at once.</p>
        ${own.map(
          (v, i) => html`<div class="ev">
            <!-- free text: rowNameError -->
            <nsb-text-field class="ev-name" mono label="Variable name" placeholder=${name} .value=${live(v.name)} .error=${nameError(i)} ?disabled=${this.busy} @paste=${(e: ClipboardEvent) => paste(e, i)} @input=${(e: Event) => edit(i, { name: eventValue(e) })}></nsb-text-field>
            <!-- free text: rowValueError -->
            <nsb-text-field class="ev-value" mono type="password" autocomplete="off" label="Variable value" placeholder="value" .value=${live(v.value)} .error=${valueError(v)} ?disabled=${this.busy} @input=${(e: Event) => edit(i, { value: eventValue(e) })}></nsb-text-field>
          </div>`
        )}
        <div class="acts">
          <nsb-button class="another" size="sm" ?disabled=${this.busy} @click=${() => (this.own = [...own, { name: "", value: "" }])}>Add another</nsb-button>
          <nsb-button class="env-file" size="sm" ?disabled=${this.busy} @click=${() => void this.loadEnvFile()}>Load .env file</nsb-button>
        </div>
        ${this.req.env_file && !this.place
          ? html`<p class="help file"><span>Read each time it is made: <code>${this.req.env_file}</code></span><nsb-button variant="text" size="sm" label="Remove the .env file" @click=${() => this.set({ env_file: null })}>Remove</nsb-button></p>`
          : nothing}`
    );
  }

  /**
   * Every group of the form, top to bottom (the Tab order follows). The text
   * fields that commit on `change` bind their value plainly, not with
   * `live()`: a render while one is being typed in (an `agent_check` answer
   * arriving) must not put the last committed value back over the typing.
   */
  private renderForm() {
    return html`${this.renderProjectGroup()} ${this.renderAgentGroup()} ${this.renderRunGroup()} ${this.renderResourcesGroup()}
    ${this.group("gets", "What it gets", html`${this.renderLibrary()}${this.droppedPicks > 0 ? html`<p class="help dropped" role="note">${droppedPicksNote(this.droppedPicks)}</p>` : nothing}`)}
    ${this.renderOwn()}`;
  }

  render() {
    const { place } = this;
    return html`<div role="dialog" aria-modal="true" aria-labelledby="new-title">
      <header>
        <h3 id="new-title">Launch an agent</h3>
        <nsb-icon-button label="Close" title="Close (Esc)" @click=${() => this.close()}>${barIcon("x")}</nsb-icon-button>
      </header>
      ${this.renderNewProject()}
      <div class="body">${this.awayOff !== null ? this.renderAwayOff(this.awayOff) : place ? this.renderPlaceForm() : this.renderForm()}</div>
      ${this.awayOff !== null
        ? html`<footer><button class="btn" @click=${() => this.close()}>Cancel</button><button class="btn primary" disabled title=${this.awayOff}>Launch</button></footer>`
        : place
          ? this.renderPlaceFoot(place)
          : this.renderFoot()}
    </div>`;
  }

  /** What is wrong and the buttons, for a sandbox on this computer. */
  private renderFoot() {
    const chosen = this.option() !== undefined || this.custom;
    const said = this.tried ? (this.fieldErrors()[0] ?? "") : "";
    const blockers = this.blockers();
    // A missing runtime file: the sandbox could not start, so Create waits (the reason above the buttons).
    const blocked = filesBlock(this.files, this.req.headless_prompt === null);
    // A missing key can be set: the way there stands with the reason.
    const keys = !this.checking && this.check.errors.some((e) => e.field === "credentials");
    const repositories = this.repositoriesWrong(this.wrongRepositories().length);
    return html`${this.error ? html`<div class="error" role="alert">${this.error}</div>` : nothing}
      ${blocked && !this.error ? html`<div class="error files" role="alert">${blocked}</div>` : nothing}
      ${blockers.length > 0 && !this.error ? html`<div class="error blockers" role="alert">${blockers.map((m) => html`<p>${m}</p>`)}</div>` : nothing}
      ${this.copying
        ? html`<div class="doing" role="status">Copying ${this.copying.name} to this computer: ${this.copyProgress?.step ?? "Connecting"}…${this.copyProgress?.percent == null ? "" : ` ${this.copyProgress.percent}%`}</div>`
        : nothing}
      <footer>
        ${repositories || said ? html`<small class="err" role="status">${repositories || said}</small>` : nothing}
        ${keys ? html`<nsb-button class="keys" variant="outline" @click=${() => this.openProviderKeys()}>Open Provider keys</nsb-button>` : nothing}
        <button class="btn" @click=${() => this.cancel()}>Cancel</button>
        <button class="btn primary" ?disabled=${this.busy || !chosen || blockers.length > 0 || repositories !== "" || blocked !== null || this.checking} title=${blockers[0] ?? (repositories || null) ?? blocked ?? (this.checking ? "Checking…" : nothing)} @click=${() => void this.submit()}>
          ${this.launchLabel(this.kept.home?.in_use === true && this.keeps() && this.req.home_volume !== "off")}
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
