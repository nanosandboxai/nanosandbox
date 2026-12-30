// Settings → Sandboxes pre-fill the New sandbox sheet; changing a field
// in the sheet never changes the saved defaults.
import { afterEach, describe, expect, it, vi } from "vitest";
import type { AgentOption } from "../src/ipc/bindings/AgentOption";
import type { SandboxDefaults } from "../src/ipc/bindings/SandboxDefaults";
import type { RuntimeFiles } from "../src/ipc/bindings/RuntimeFiles";
import { clearIpc, ipcCalls, stubIpc } from "./support/ipc";
import "../src/components/nsb-new-agent";
import { NsbNewAgent as NsbNewAgentClass } from "../src/components/nsb-new-agent";
import type { NewAgentReq } from "../src/ipc/bindings/NewAgentReq";
import { defaultSettings } from "../src/settings";
import type { NsbTextField } from "@nanosandbox/ui/text-field";
import type { NsbSegmented } from "@nanosandbox/ui/segmented";
import type { NsbCombobox } from "@nanosandbox/ui/combobox";
import type { NsbSelect } from "@nanosandbox/ui/select";
import { setHostLimits } from "../src/validation";
import type { StoreEntry } from "../src/ipc/bindings/StoreEntry";
import type { NsbEntryPicker } from "../src/components/nsb-entry-picker";
import type { NsbCheckbox } from "@nanosandbox/ui/checkbox";
import type { CreateCheck } from "../src/ipc/bindings/CreateCheck";
import type { CredentialStatus } from "../src/ipc/bindings/CredentialStatus";

type El = NsbNewAgentClass;

const opt = (name: string, models: string[], cpus: number, memory_mb: number): AgentOption => ({
  name,
  label: name,
  provider: null,
  providers: [],
  models,
  default_model: models[0] ?? null,
  cpus,
  memory_mb,
  interactive_sign_in: true
});

const CATALOG = [opt("claude", ["claude-opus-4", "claude-sonnet-4-5"], 2, 2048), opt("codex", ["gpt-5", "gpt-5.4-mini"], 4, 4096)];

function defaults(over: Partial<SandboxDefaults> = {}): SandboxDefaults {
  return { ...defaultSettings().defaults, ...over };
}

/** What the faked system folder picker answers (null = cancelled). */
let picked: string | null = null;
/** The options the folder picker was opened with. */
let pickerOptions: Record<string, unknown> | null = null;

/** What `store_list` answers per store (none by default), and the last `agent_create` request. */
let stores: Record<string, StoreEntry[]> = { secret: [], env: [] };
const created: { req: Record<string, unknown> | null } = { req: null };

/** What `agent_check` answers (nothing to say by default), and which keys `env_keys` finds. */
let check: CreateCheck = { errors: [], notes: [] };
let foundKeys: string[] = [];
/** `agent_check` never answers. */
let hang = false;

/** What `runtime_files` answers (no problem by default). */
let files: RuntimeFiles = { problems: [], fix: "", can_repair: false };

async function mount(d: SandboxDefaults | null, initial = {}, status: (project: string) => string = () => "git, clean"): Promise<El> {
  stubIpc({
    runtime_files: () => files,
    agents_catalog: () => CATALOG,
    agent_add_command: () => "/add",
    project_status: (args) => status(String(args.project)),
    env_keys: (args) => (args.keys as string[]).map((key) => ({ key, configured: foundKeys.includes(key) })),
    agent_check: () => (hang ? new Promise(() => {}) : check),
    store_list: (args) => ({ entries: stores[String(args.kind)] ?? [], store: "encrypted secret store" }),
    agent_create: (args) => {
      created.req = args.req as Record<string, unknown>;
      return 7;
    },
    "plugin:dialog|open": (args) => {
      pickerOptions = (args.options ?? null) as Record<string, unknown> | null;
      return picked;
    }
  });
  const el = document.createElement("nsb-new-agent") as El;
  el.defaults = d;
  el.initial = initial;
  document.body.append(el);
  await vi.waitFor(() => expect(el.catalog.length).toBe(2));
  await el.updateComplete;
  return el;
}

afterEach(() => {
  document.body.innerHTML = "";
  clearIpc();
});

describe("new sandbox defaults", () => {
  it("defaults_prefill_the_sheet", async () => {
    const el = await mount(
      defaults({ agent: "codex", models: { codex: "gpt-5.4-mini", claude: "claude-sonnet-4-5" }, cpus: 6, memory_mb: 8192, timeout_secs: 900, permissions: "accept-edits" })
    );
    expect(el.req).toMatchObject({ agent: "codex", model: "gpt-5.4-mini", cpus: 6, memory_mb: 8192, timeout_secs: 900, permissions: "accept-edits" });
    expect(el.memoryGb).toBe("8");
    // Another agent takes its own default model; the global resources stay.
    el.shadowRoot?.querySelector<HTMLButtonElement>('[role="radio"][aria-checked="false"]')?.click();
    await el.updateComplete;
    expect(el.req).toMatchObject({ agent: "claude", model: "claude-sonnet-4-5", cpus: 6, memory_mb: 8192 });
  });

  it("built_in_values_without_defaults", async () => {
    const el = await mount(defaults());
    expect(el.req).toMatchObject({ agent: "claude", model: "claude-opus-4", cpus: 2, memory_mb: 2048, timeout_secs: null, permissions: null });
    const none = await mount(null);
    expect(none.req).toMatchObject({ agent: "claude", model: "claude-opus-4", cpus: 2 });
  });

  it("a_saved_memory_off_the_step_is_adjusted_visibly_and_the_request_matches_the_field", async () => {
    setHostLimits({ cpu_count: 10, memory_total_bytes: 16 * 2 ** 30, memory_available_bytes: null, disk_free_bytes: null });
    try {
      const el = await mount(defaults({ memory_mb: 3000 }));
      // What Create sends is what the field shows: 3 GB, not the raw 3000 MiB.
      expect([el.memoryGb, el.req.memory_mb]).toEqual(["3", 3072]);
      expect(el.memoryNote).toBe("Set to 3 GB (was 2.93 GB): memory goes in 0.5 GB steps up to this computer's RAM");
      const field = el.shadowRoot?.querySelector<NsbTextField>("nsb-text-field#memory");
      expect(field?.help).toBe(el.memoryNote);
      expect(el.fieldErrors()).toEqual([]);
      // Above this computer's RAM: down to it, said so.
      const big = await mount(defaults({ memory_mb: 64 * 1024 }));
      expect([big.memoryGb, big.req.memory_mb]).toEqual(["16", 16 * 1024]);
      expect(big.memoryNote).toContain("was 64 GB");
      // A request that still differs from the field is caught.
      big.req = { ...big.req, memory_mb: 3000 };
      expect(big.fieldErrors()).toEqual(["Memory: Use steps of 0.5"]);
    } finally {
      setHostLimits(null);
    }
  });

  it("an_unknown_model_is_accepted_with_a_note", async () => {
    const el = await mount(defaults({ models: { claude: "claude-next-9" } }));
    expect(el.req.model).toBe("claude-next-9");
    expect(el.fieldErrors()).toEqual([]);
    const model = el.shadowRoot?.querySelector<NsbCombobox>("nsb-combobox#model");
    expect(model?.help).toBe("Not in this agent's model list. It's passed to the agent as written.");
  });

  it("an_unknown_default_agent_falls_back_to_the_first", async () => {
    const el = await mount(defaults({ agent: "cursor" }));
    expect(el.req.agent).toBe("claude");
  });

  it("the_prefill_wins_over_defaults", async () => {
    const el = await mount(defaults({ agent: "codex", cpus: 6 }), { agent: "claude", cpus: 1 });
    expect(el.req).toMatchObject({ agent: "claude", cpus: 1 });
  });

  it("sheet_override_does_not_change_saved_defaults", async () => {
    const d = defaults({ agent: "codex", cpus: 6, models: { codex: "gpt-5" } });
    const snapshot = JSON.stringify(d);
    const el = await mount(d);
    // The kit fields: type into their inner input, then commit (change / blur).
    const inner = (sel: string) => {
      const input = el.shadowRoot?.querySelector(sel)?.shadowRoot?.querySelector("input");
      if (!input) throw new Error(`no ${sel} field`);
      return input;
    };
    const cpus = inner("#cpus");
    cpus.value = "1";
    cpus.dispatchEvent(new Event("input"));
    cpus.dispatchEvent(new Event("change"));
    const model = inner("#model");
    model.value = "gpt-5.4-mini";
    model.dispatchEvent(new Event("input"));
    model.dispatchEvent(new Event("blur"));
    await el.updateComplete;
    expect(el.req).toMatchObject({ cpus: 1, model: "gpt-5.4-mini" });
    expect(JSON.stringify(d)).toBe(snapshot);
    expect(ipcCalls).not.toContain("settings_set");
  });

  // Every control is the kit's (Task 34): Mode is a segmented control, the
  // prompt a multiline field.
  it("kit_controls_drive_mode_and_prompt", async () => {
    const el = await mount(defaults());
    const root = el.shadowRoot;
    const mode = root?.querySelector<NsbSegmented>("nsb-segmented#mode");
    expect(mode?.options.map((o) => o.label)).toEqual(["Interactive", "Headless (-p)"]);
    mode?.dispatchEvent(new CustomEvent("change", { detail: { value: "headless" } }));
    await el.updateComplete;
    expect(el.req.headless_prompt).toBe("");
    const prompt = root?.querySelector<HTMLElement & { multiline: boolean }>("#prompt");
    expect(prompt?.multiline).toBe(true);
    const ta = prompt?.shadowRoot?.querySelector("textarea");
    if (!ta) throw new Error("no prompt textarea");
    ta.value = "fix the tests";
    ta.dispatchEvent(new Event("input"));
    ta.dispatchEvent(new Event("change"));
    await el.updateComplete;
    expect(el.req.headless_prompt).toBe("fix the tests");

  });
});

describe("missing runtime files", () => {
  const agent = "The runtime files are incomplete: exec-agent is missing from /h/guest-bin.";
  const fix = "Copy it from an installed runtime (~/.nanosandbox) or run scripts/install.sh.";
  const create = (el: El) => el.shadowRoot?.querySelector<HTMLButtonElement>("footer .btn.primary") ?? null;

  it("create_waits_for_a_missing_exec_agent_only_in_interactive_mode", async () => {
    files = { problems: [{ file: "exec-agent", reason: agent, interactive_only: true, warning: false }], fix, can_repair: false };
    try {
      const el = await mount(defaults());
      await vi.waitFor(() => expect(el.files).not.toBeNull());
      await el.updateComplete;
      expect(create(el)?.disabled).toBe(true);
      expect(create(el)?.title).toBe(`${agent} ${fix}`);
      expect(el.shadowRoot?.querySelector(".error.files")?.textContent).toBe(`${agent} ${fix}`);
      await el.submit();
      expect(ipcCalls).not.toContain("agent_create");
      // A headless sandbox has no terminal: it does not need the exec agent.
      el.shadowRoot?.querySelector<NsbSegmented>("nsb-segmented#mode")?.dispatchEvent(new CustomEvent("change", { detail: { value: "headless" } }));
      await el.updateComplete;
      expect(el.shadowRoot?.querySelector(".error.files")).toBeNull();
      expect(create(el)?.title).not.toContain("exec-agent");
    } finally {
      files = { problems: [], fix: "", can_repair: false };
    }
  });

  it("a_missing_gvproxy_leaves_create_enabled", async () => {
    const gv = "gvproxy is missing from /h/bin — sandboxes use simpler networking and may clash on ports.";
    files = { problems: [{ file: "gvproxy", reason: gv, interactive_only: false, warning: true }], fix, can_repair: false };
    try {
      const el = await mount(defaults());
      await vi.waitFor(() => expect(el.files).not.toBeNull());
      await vi.waitFor(() => expect(el.checking).toBe(false));
      await el.updateComplete;
      expect(el.shadowRoot?.querySelector(".error.files")).toBeNull();
      expect(create(el)?.disabled).toBe(false);
    } finally {
      files = { problems: [], fix: "", can_repair: false };
    }
  });

  it("a_missing_libkrunfw_blocks_every_mode", async () => {
    const lib = "The runtime files are incomplete: libkrunfw (libkrunfw.5.dylib) is missing from /h/libs.";
    files = { problems: [{ file: "libkrunfw", reason: lib, interactive_only: false, warning: false }], fix, can_repair: false };
    try {
      const el = await mount(defaults());
      await vi.waitFor(() => expect(el.files).not.toBeNull());
      el.shadowRoot?.querySelector<NsbSegmented>("nsb-segmented#mode")?.dispatchEvent(new CustomEvent("change", { detail: { value: "headless" } }));
      await el.updateComplete;
      expect(create(el)?.disabled).toBe(true);
      expect(el.shadowRoot?.querySelector(".error.files")?.textContent).toBe(`${lib} ${fix}`);
    } finally {
      files = { problems: [], fix: "", can_repair: false };
    }
  });
});

describe("project as git repo or folder", () => {
  const STATUS = (p: string) => (p.endsWith("/notes") ? "no git" : "git, clean");
  const seg = (el: El) => el.shadowRoot?.querySelector<NsbSegmented>("nsb-segmented#project-mode") ?? null;
  const branch = (el: El) => el.shadowRoot?.querySelector("#branch") ?? null;
  const help = (el: El) => el.shadowRoot?.querySelector(".form > .help")?.textContent ?? null;

  it("a_git_project_defaults_to_git_repo_with_a_branch", async () => {
    const el = await mount(defaults(), { project: "/code/app" }, STATUS);
    await vi.waitFor(() => expect(el.projectInfo).toBe("git, clean"));
    await el.updateComplete;
    expect(seg(el)?.options.map((o) => [o.label, o.disabled ?? false])).toEqual([
      ["Git repo", false],
      ["Folder", false]
    ]);
    expect(seg(el)?.value).toBe("git");
    expect(el.req.project_mode).toBe("git");
    expect(branch(el)).not.toBeNull();
    expect(help(el)).toBeNull();
    // Not wrapped in the "Not a git repository" tooltip.
    expect(el.shadowRoot?.querySelector("nsb-tooltip")).toBeNull();

    // Folder by hand: the branch field goes, the help says what it means.
    seg(el)?.dispatchEvent(new CustomEvent("change", { detail: { value: "folder" } }));
    await el.updateComplete;
    expect(el.req.project_mode).toBe("folder");
    expect(branch(el)).toBeNull();
    expect(help(el)).toBe("The agent edits files in this folder directly. Nothing is copied, and there is no branch to review.");
  });

  it("a_folder_that_is_not_a_git_repository_defaults_to_folder_and_disables_git", async () => {
    const el = await mount(defaults(), { project: "/home/me/notes" }, STATUS);
    await vi.waitFor(() => expect(el.req.project_mode).toBe("folder"));
    await el.updateComplete;
    expect(seg(el)?.options.map((o) => [o.label, o.disabled ?? false])).toEqual([
      ["Git repo", true],
      ["Folder", false]
    ]);
    const tip = el.shadowRoot?.querySelector<HTMLElement & { text: string }>("nsb-tooltip");
    expect(tip?.text).toBe("Not a git repository");
    expect(tip?.querySelector("nsb-segmented#project-mode")).not.toBeNull();
    expect(branch(el)).toBeNull();

    // Back to a git project: Git repo again (Folder was not picked by hand).
    const project = el.shadowRoot?.querySelector("#project");
    project?.dispatchEvent(new CustomEvent("change", { detail: { value: "/code/app" } }));
    await vi.waitFor(() => expect(el.req.project_mode).toBe("git"));
    await el.updateComplete;
    expect(branch(el)).not.toBeNull();
  });

  it("a_new_project_picks_project_as_again", async () => {
    const el = await mount(defaults(), { project: "/code/app" }, STATUS);
    await vi.waitFor(() => expect(el.projectInfo).toBe("git, clean"));
    await el.updateComplete;
    seg(el)?.dispatchEvent(new CustomEvent("change", { detail: { value: "folder" } }));
    await el.updateComplete;
    // Picked by hand, then a new project: the new project's kind picks again.
    const project = el.shadowRoot?.querySelector("#project");
    expect(el.req.project_mode).toBe("folder");
    project?.dispatchEvent(new CustomEvent("change", { detail: { value: "/code/other" } }));
    await vi.waitFor(() => expect(el.req.project_mode).toBe("git"));
    expect(el.req.project).toBe("/code/other");
  });

  it("choose_folder_fills_project_and_runs_the_same_checks", async () => {
    const el = await mount(defaults(), { project: "/code/app" }, STATUS);
    await vi.waitFor(() => expect(el.req.project_mode).toBe("git"));
    await el.updateComplete;
    const button = el.shadowRoot?.querySelector<HTMLElement>(".pick nsb-button");
    expect(button?.textContent?.trim()).toBe("Choose folder");
    // A folder with no git repository: Folder, Git repo off, no branch.
    picked = "/home/me/notes";
    button?.click();
    await vi.waitFor(() => expect(el.req.project).toBe("/home/me/notes"));
    expect(pickerOptions).toMatchObject({ directory: true, multiple: false, defaultPath: "/code/app" });
    await vi.waitFor(() => expect(el.req.project_mode).toBe("folder"));
    await el.updateComplete;
    expect(el.projectInfo).toBe("no git");
    expect(el.shadowRoot?.querySelector<NsbCombobox>("#project")?.value).toBe("/home/me/notes");
    expect(seg(el)?.options.map((o) => o.disabled ?? false)).toEqual([true, false]);
    expect(branch(el)).toBeNull();
    // A git repository: Git repo again.
    picked = "/code/other";
    button?.click();
    await vi.waitFor(() => expect(el.req.project_mode).toBe("git"));
    expect(el.req.project).toBe("/code/other");
    // Cancelled: nothing changes.
    picked = null;
    button?.click();
    await new Promise((r) => setTimeout(r, 0));
    expect(el.req.project).toBe("/code/other");
  });

  it("an_unknown_folder_resets_project_as_to_folder", async () => {
    const status = (p: string) => {
      if (p === "/gone") throw { code: "NotFound", message: "no such folder" };
      return "git, clean";
    };
    const el = await mount(defaults(), { project: "/code/app" }, status);
    await vi.waitFor(() => expect(el.projectInfo).toBe("git, clean"));
    expect(el.req.project_mode).toBe("git");
    const project = el.shadowRoot?.querySelector("#project");
    project?.dispatchEvent(new CustomEvent("change", { detail: { value: "/gone" } }));
    await vi.waitFor(() => expect(el.projectInfo).toBe("not found"));
    expect(el.req.project_mode).toBe("folder");
  });

  it("no_project_shows_no_project_as_and_keeps_the_branch", async () => {
    const el = await mount(defaults({ project: "ask" }), {}, STATUS);
    expect(el.req.project).toBeNull();
    expect(seg(el)).toBeNull();
    expect(branch(el)).not.toBeNull();
  });

  it("start_empty_puts_the_project_aside_and_brings_it_back", async () => {
    const el = await mount(defaults(), { project: "/code/app", branch: "fix" }, STATUS);
    const start = () => el.shadowRoot?.querySelector<HTMLElement & { value: string }>("#start");
    const pick = async (value: string) => {
      start()?.dispatchEvent(new CustomEvent("change", { detail: { value } }));
      await el.updateComplete;
    };
    expect(start()?.value).toBe("project");
    await pick("empty");
    expect(el.req).toMatchObject({ project: null, branch: null });
    expect(el.shadowRoot?.querySelector("#project")).toBeNull();
    expect(branch(el)).toBeNull();
    expect(el.fieldErrors()).toEqual([]);
    await pick("project");
    expect(el.req.project).toBe("/code/app");
    // Kept for the next sheet as it was: empty.
    const again = await mount(defaults(), { project: null }, STATUS);
    expect(again.shadowRoot?.querySelector<HTMLElement & { value: string }>("#start")?.value).toBe("empty");
  });

  it("a_prefilled_folder_mode_is_kept", async () => {
    const el = await mount(defaults(), { project: "/code/app", project_mode: "folder" }, STATUS);
    await vi.waitFor(() => expect(el.projectInfo).toBe("git, clean"));
    await el.updateComplete;
    expect(el.req.project_mode).toBe("folder");
    expect(branch(el)).toBeNull();
  });
});

describe("environment picker", () => {
  const entry = (id: string, name: string, variable: string, value: string | null, def: boolean): StoreEntry => ({ id, name, variable, value, default: def, changed_ms: 0, missing: false, used_by: [] });

  it("the_sheet_picks_store_entries_and_create_sends_picks_and_no_values", async () => {
    stores = {
      secret: [entry("s1", "GITHUB_TOKEN", "GITHUB_TOKEN", null, true), entry("s2", "work-openai", "OPENAI_API_KEY", null, false)],
      env: [entry("e1", "NODE_ENV", "NODE_ENV", "development", true), entry("e2", "staging-api", "API_URL", "https://staging.internal", false)]
    };
    Object.assign(created, { req: null });
    try {
      const el = await mount(defaults());
      const picker = () => el.shadowRoot?.querySelector<NsbEntryPicker>("nsb-entry-picker") ?? null;
      await vi.waitFor(() => expect(picker()?.rows.length).toBe(4));
      await picker()?.updateComplete;
      // Defaults start ticked; nothing is picked yet.
      expect(el.req.picks).toEqual({ picked: [], excluded: [] });
      const ticked = () => [...(picker()?.shadowRoot?.querySelectorAll<NsbCheckbox>("tr[data-id] nsb-checkbox") ?? [])].filter((b) => b.checked).map((b) => b.closest("tr")?.dataset.id);
      expect(ticked()).toEqual(["s1", "e1"]);
      // Pick work-openai and leave NODE_ENV out.
      for (const id of ["s2", "e1"]) {
        const b = picker()?.shadowRoot?.querySelector<NsbCheckbox>(`tr[data-id="${id}"] nsb-checkbox`);
        if (!b) throw new Error(`no ${id}`);
        b.checked = !b.checked;
        b.dispatchEvent(new CustomEvent("change", { detail: { checked: b.checked }, bubbles: true, composed: true }));
        await picker()?.updateComplete;
      }
      expect(el.req.picks).toEqual({ picked: ["s2"], excluded: ["e1"] });
      await vi.waitFor(() => expect(el.checking).toBe(false));
      await el.submit();
      expect(created.req?.picks).toEqual({ picked: ["s2"], excluded: ["e1"] });
      // Ids only: no `env` list and no value crosses to Rust.
      expect(created.req).not.toHaveProperty("env");
      expect(JSON.stringify(created.req)).not.toContain("development");
    } finally {
      stores = { secret: [], env: [] };
    }
  });
});

describe("checks before create", () => {
  const create = (el: El) => el.shadowRoot?.querySelector<HTMLButtonElement>("footer .btn.primary") ?? null;
  const field = <T extends Element>(el: El, sel: string) => el.shadowRoot?.querySelector<T>(sel) ?? null;
  const alerts = (el: El) => [...(el.shadowRoot?.querySelectorAll(".error.blockers p") ?? [])].map((p) => p.textContent);
  const entry = (id: string, name: string, variable: string, missing: boolean): StoreEntry => ({ id, name, variable, value: null, default: false, changed_ms: 0, missing, used_by: [] });

  afterEach(() => {
    check = { errors: [], notes: [] };
    foundKeys = [];
    stores = { secret: [], env: [] };
  });

  it("the_project_folders_reason_shows_under_project_and_blocks_create", async () => {
    const home = "Choose a project folder inside your home folder, not the home folder itself";
    const clone = "This folder is a sandbox's working copy — choose the original project";
    const status = (p: string) => {
      if (p === "/Users/me") throw { code: "Conflict", message: home };
      if (p.includes("/clones/")) throw { code: "Conflict", message: clone };
      if (p === "/etc/hosts") throw { code: "NotFound", message: "No folder at this path" };
      return "git, clean";
    };
    for (const [project, msg] of [
      ["/Users/me", home],
      ["/Users/me/.nanosandbox/clones/abc/claude-1", clone],
      ["/etc/hosts", "No folder at this path"]
    ]) {
      const el = await mount(defaults(), { project }, status);
      await vi.waitFor(() => expect(el.fieldErrors()).toContain(`Project: ${msg}`));
      await el.updateComplete;
      expect(field<NsbCombobox>(el, "nsb-combobox#project")?.error).toBe(msg);
      expect(create(el)?.disabled).toBe(true);
      expect(create(el)?.title).toBe(`Project: ${msg}`);
    }
  });

  it("a_branch_in_use_blocks_create_and_an_existing_branch_gets_a_note", async () => {
    check = { errors: [{ field: "branch", message: "Branch feat/y is used by sandbox claude-1" }], notes: [] };
    const el = await mount(defaults(), { project: "/code/app", branch: "feat/y" });
    await vi.waitFor(() => expect(el.fieldErrors()).toContain("Branch: Branch feat/y is used by sandbox claude-1"));
    await el.updateComplete;
    expect(field<NsbTextField>(el, "nsb-text-field#branch")?.error).toBe("Branch feat/y is used by sandbox claude-1");
    expect(create(el)?.disabled).toBe(true);
    check = { errors: [], notes: [{ field: "branch", message: "Exists — the sandbox will use feat/x-2" }] };
    const ok = await mount(defaults(), { project: "/code/app", branch: "feat/x" });
    await vi.waitFor(() => expect(field<NsbTextField>(ok, "nsb-text-field#branch")?.help).toBe("Exists — the sandbox will use feat/x-2"));
    expect(ok.fieldErrors()).toEqual([]);
    expect(create(ok)?.disabled).toBe(false);
  });

  it("core_errors_and_unfound_keys_block_create_with_creates_own_words", async () => {
    check = {
      errors: [
        { field: "name", message: "A sandbox named claude-1 already exists" },
        { field: "env_file", message: "could not read /code/.env: No such file or directory (os error 2)" }
      ],
      notes: []
    };
    foundKeys = ["GITHUB_TOKEN"];
    const el = await mount(defaults(), { name: "claude-1", use_env: ["GITHUB_TOKEN", "NOPE_KEY"], env_file: "/code/.env" });
    await vi.waitFor(() => expect(alerts(el)).toHaveLength(2));
    expect(alerts(el)).toEqual([
      "environment key(s) not found in the app's environment, login shell or secret store: NOPE_KEY",
      "could not read /code/.env: No such file or directory (os error 2)"
    ]);
    // A name in use shows under the Name field (like a branch in use).
    expect(el.fieldErrors()).toContain("Name: A sandbox named claude-1 already exists");
    expect(create(el)?.disabled).toBe(true);
    Object.assign(created, { req: null });
    await el.submit();
    expect(created.req).toBeNull();
  });

  it("a_used_secret_with_no_value_blocks_create_and_unknown_picks_are_dropped", async () => {
    stores = { secret: [entry("s1", "work-openai", "OPENAI_API_KEY", true)], env: [] };
    const el = await mount(defaults(), { picks: { picked: ["s1", "gone0000gone0000"], excluded: ["gone1111gone1111"] } });
    await vi.waitFor(() => expect(el.req.picks).toEqual({ picked: ["s1"], excluded: [] }));
    // Not silently: a note under the picker says so (Create is not blocked by it).
    await vi.waitFor(() => expect(el.shadowRoot?.querySelector(".help.dropped")?.textContent).toBe("1 picked entry no longer exists and was removed"));
    await vi.waitFor(() => expect(alerts(el)).toEqual(["work-openai has no value in the secret store — set it again on the Secrets page"]));
    expect(create(el)?.disabled).toBe(true);
  });

  it("vcpus_and_memory_over_whats_free_get_a_note_but_create_stays_on", async () => {
    check = {
      errors: [],
      notes: [
        { field: "cpus", message: "Running sandboxes leave 2 vCPUs free — it may not start until one stops" },
        { field: "memory", message: "Running sandboxes leave 1.5 GB free — it may not start until one stops" }
      ]
    };
    const el = await mount(defaults());
    await vi.waitFor(() => expect(field<NsbTextField>(el, "nsb-text-field#cpus")?.help).toContain("leave 2 vCPUs free"));
    expect(field<NsbTextField>(el, "nsb-text-field#memory")?.help).toContain("leave 1.5 GB free");
    expect(create(el)?.disabled).toBe(false);
  });
});

describe("sheet behaviour (phase 1)", () => {
  const q = <T extends Element>(el: El, sel: string) => el.shadowRoot?.querySelector<T>(sel) ?? null;
  const type = async (el: El, sel: string, v: string) => {
    q<NsbTextField>(el, sel)?.dispatchEvent(new CustomEvent("input", { detail: { value: v } }));
    q<NsbTextField>(el, sel)?.dispatchEvent(new CustomEvent("change", { detail: { value: v } }));
    await el.updateComplete;
  };
  const pickAgent = async (el: El, name: string) => {
    [...(el.shadowRoot?.querySelectorAll<HTMLButtonElement>('[role="radio"]') ?? [])].find((b) => b.textContent?.includes(name))?.click();
    await el.updateComplete;
  };

  afterEach(() => {
    check = { errors: [], notes: [] };
  });

  it("typed_vcpus_and_memory_survive_an_agent_switch_and_untouched_ones_follow", async () => {
    const el = await mount(defaults());
    await type(el, "nsb-text-field#cpus", "3");
    await pickAgent(el, "codex");
    // vCPUs typed here stay; memory was not touched: codex's own 4 GB.
    expect(el.req).toMatchObject({ agent: "codex", cpus: 3, memory_mb: 4096 });
    expect(el.cpusText).toBe("3");
    await type(el, "nsb-text-field#memory", "1.5");
    await pickAgent(el, "claude");
    expect(el.req).toMatchObject({ agent: "claude", cpus: 3, memory_mb: 1536 });
    expect(el.memoryGb).toBe("1.5");
    // A typed value that breaks its rule stays as typed through a switch.
    await type(el, "nsb-text-field#cpus", "0");
    await pickAgent(el, "codex");
    expect(el.cpusText).toBe("0");
    expect(el.fieldErrors().some((e) => e.startsWith("vCPUs: "))).toBe(true);
  });

  it("an_optional_name_uses_the_name_rule_and_the_duplicate_check", async () => {
    const el = await mount(defaults());
    const name = q<NsbTextField>(el, "nsb-text-field#name");
    expect(name?.label).toBe("Name");
    expect(name?.placeholder).toBe("automatic (claude-…)");
    expect(el.req.name).toBeNull();
    await type(el, "nsb-text-field#name", "-bad");
    expect(el.fieldErrors()).toContain("Name: Start with a letter or digit");
    expect(el.req.name).toBe("-bad");
    check = { errors: [{ field: "name", message: "A sandbox named review already exists" }], notes: [] };
    await type(el, "nsb-text-field#name", "review");
    await vi.waitFor(() => expect(el.fieldErrors()).toContain("Name: A sandbox named review already exists"));
    await el.updateComplete;
    expect(q<NsbTextField>(el, "nsb-text-field#name")?.error).toBe("A sandbox named review already exists");
    expect(q<HTMLButtonElement>(el, "footer .btn.primary")?.disabled).toBe(true);
    // Blank again: automatic, nothing to check.
    check = { errors: [], notes: [] };
    await type(el, "nsb-text-field#name", "");
    expect(el.req.name).toBeNull();
  });

  it("timeout_takes_a_unit_and_sends_seconds", async () => {
    const el = await mount(defaults({ timeout_secs: 7200 }));
    // The saved default (seconds) shows in its best unit.
    expect(el.timeoutText).toBe("2");
    expect(el.timeoutUnit).toBe("hours");
    expect(q<NsbTextField>(el, "nsb-text-field#timeout")?.placeholder).toBe("No timeout");
    await type(el, "nsb-text-field#timeout", "45");
    expect(el.req.timeout_secs).toBe(45 * 3600);
    // Another unit keeps the same time when it converts exactly.
    q<NsbSelect>(el, "nsb-select#timeout-unit")?.dispatchEvent(new CustomEvent("change", { detail: { value: "minutes" } }));
    await el.updateComplete;
    expect([el.timeoutText, el.req.timeout_secs]).toEqual(["2700", 45 * 3600]);
    await type(el, "nsb-text-field#timeout", "");
    expect(el.req.timeout_secs).toBeNull();
    const odd = await mount(defaults({ timeout_secs: 90 }));
    expect([odd.timeoutText, odd.timeoutUnit]).toEqual(["90", "seconds"]);
    // Seconds are always offered; a unit change converts when it is exact…
    const unit = () => q<NsbSelect>(odd, "nsb-select#timeout-unit");
    expect(unit()?.options.map((o) => o.value)).toEqual(["seconds", "minutes", "hours"]);
    unit()?.dispatchEvent(new CustomEvent("change", { detail: { value: "minutes" } }));
    await odd.updateComplete;
    expect([odd.timeoutText, odd.timeoutUnit, odd.req.timeout_secs]).toEqual(["1.5", "minutes", 90]);
    unit()?.dispatchEvent(new CustomEvent("change", { detail: { value: "seconds" } }));
    await odd.updateComplete;
    expect([odd.timeoutText, odd.req.timeout_secs]).toEqual(["90", 90]);
    // …and keeps the number when it is not (7 s is no whole number of thousandths of an hour).
    await type(odd, "nsb-text-field#timeout", "7");
    unit()?.dispatchEvent(new CustomEvent("change", { detail: { value: "hours" } }));
    await odd.updateComplete;
    expect([odd.timeoutText, odd.req.timeout_secs]).toEqual(["7", 7 * 3600]);
    // A decimal is fine when it comes to whole seconds, else the field says why.
    await type(odd, "nsb-text-field#timeout", "0.5");
    expect(odd.req.timeout_secs).toBe(1800);
    await type(odd, "nsb-text-field#timeout", "0.0003");
    expect(odd.fieldErrors()).toContain("Timeout: Use a value that comes to whole seconds");
  });

  it("permissions_show_plain_labels_and_help_and_headless_says_it_allows_everything", async () => {
    const el = await mount(defaults());
    const perm = () => q<NsbSelect>(el, "nsb-select#permissions");
    expect(perm()?.options.map((o) => o.label)).toEqual(["Ask first", "Accept edits", "Allow everything"]);
    expect(perm()?.help).toBe("The agent asks before it edits files or runs commands.");
    perm()?.dispatchEvent(new CustomEvent("change", { detail: { value: "accept-edits" } }));
    await el.updateComplete;
    expect(el.req.permissions).toBe("accept-edits");
    expect(perm()?.help).toBe("File edits go ahead without asking; commands still ask.");
    q<NsbSegmented>(el, "nsb-segmented#mode")?.dispatchEvent(new CustomEvent("change", { detail: { value: "headless" } }));
    await el.updateComplete;
    expect(perm()?.help).toBe("Headless runs always allow everything: no one is there to answer.");
    expect(perm()?.disabled).toBe(true);
    // It shows what applies, and sends nothing (the /add line has no --permissions).
    expect(perm()?.value).toBe("allow-all");
    expect(el.req.permissions).toBeNull();
    // Back to Interactive: the choice comes back.
    q<NsbSegmented>(el, "nsb-segmented#mode")?.dispatchEvent(new CustomEvent("change", { detail: { value: "interactive" } }));
    await el.updateComplete;
    expect(el.req.permissions).toBe("accept-edits");
    expect(perm()?.value).toBe("accept-edits");
  });

  it("headless_says_it_needs_a_key_and_shows_a_read_only_log", async () => {
    const el = await mount(defaults());
    expect(q(el, ".help.headless")).toBeNull();
    q<NsbSegmented>(el, "nsb-segmented#mode")?.dispatchEvent(new CustomEvent("change", { detail: { value: "headless" } }));
    await el.updateComplete;
    const help = q(el, ".help.headless")?.textContent ?? "";
    expect(help).toContain("needs a provider key");
    expect(help).toContain("read-only log");
  });

  it("the_branch_placeholder_is_plain_words", async () => {
    const el = await mount(defaults(), { project: "/code/app" });
    expect(q<NsbTextField>(el, "nsb-text-field#branch")?.placeholder).toBe("new branch, named automatically");
  });

  it("project_ask_starts_with_no_project_even_with_recent_ones", async () => {
    stubIpc({ agents_catalog: () => CATALOG, agent_add_command: () => "/add", agent_check: () => check, store_list: () => ({ entries: [], store: "s" }), runtime_files: () => files });
    const make = (project: "ask" | "last_used") => {
      const el = document.createElement("nsb-new-agent") as El;
      el.defaults = defaults({ project });
      el.recent = [{ path: "/code/recent", last_used_ms: 1 }];
      document.body.append(el);
      return el;
    };
    const ask = make("ask");
    const last = make("last_used");
    try {
      expect(ask.req.project).toBeNull();
      expect(last.req.project).toBe("/code/recent");
    } finally {
      ask.remove();
      last.remove();
    }
  });

  it("the_add_line_names_what_it_leaves_out_and_copy_still_works", async () => {
    const el = await mount(defaults());
    await vi.waitFor(() => expect(el.command).toBe("/add"));
    await el.updateComplete;
    expect(q(el, ".cmdline .left-out")).toBeNull();
    await type(el, "nsb-text-field#cpus", "5");
    await vi.waitFor(() => expect(q(el, ".cmdline .left-out")?.textContent).toBe("Not in the /add line (no flag for it): vCPUs"));
    expect(q<HTMLButtonElement>(el, ".cmdline button")?.disabled).toBe(false);
  });
});

describe("credentials and --use-env names (phase 2)", () => {
  const q = <T extends Element>(el: El, sel: string) => el.shadowRoot?.querySelector<T>(sel) ?? null;
  const creds = (el: El) => (q(el, ".creds")?.textContent ?? "").replace(/\s+/g, " ").trim();
  const alerts = (el: El) => [...(el.shadowRoot?.querySelectorAll(".error.blockers p") ?? [])].map((p) => p.textContent);
  const MISSING = "Agent 'claude' is missing credentials: set one of ANTHROPIC_API_KEY, CLAUDE_CODE_OAUTH_TOKEN in Settings → Provider keys (saved in the encrypted secret store), in the environment the app was started from, or in an env file. A headless agent cannot sign in or set up keys inside the agent.";

  afterEach(() => {
    check = { errors: [], notes: [] };
    foundKeys = [];
  });

  const status = (over: Partial<CredentialStatus> = {}): CredentialStatus => ({ keys: [], sign_in: false, missing: null, store_problem: null, ...over });
  const answer = async (el: El, c: CreateCheck) => {
    check = c;
    // Switching the mode asks again (the last answer is dropped).
    const next = el.req.headless_prompt === null ? "headless" : "interactive";
    el.shadowRoot?.querySelector<NsbSegmented>("nsb-segmented#mode")?.dispatchEvent(new CustomEvent("change", { detail: { value: next } }));
    expect(el.checking).toBe(true);
    await vi.waitFor(() => expect(el.checking).toBe(false));
    await el.updateComplete;
  };

  it("a_found_key_says_where_it_really_comes_from", async () => {
    check = { errors: [], notes: [], credentials: status({ keys: [{ key: "ANTHROPIC_API_KEY", source: "environment" }, { key: "CLAUDE_CODE_OAUTH_TOKEN", source: null }], sign_in: true }) };
    const el = await mount(defaults());
    await vi.waitFor(() => expect(el.checking).toBe(false));
    await el.updateComplete;
    expect(q(el, "section.grp.credentials > h4")?.textContent).toBe("Credentials");
    expect(creds(el)).toBe("Uses ANTHROPIC_API_KEY from this computer's environment");
    for (const [source, words] of [
      ["login_shell", "from your login shell"],
      ["stored", "saved in the app (Settings → Provider keys)"],
      ["sandbox", "from this sandbox's variables or env file"],
      ["default", "from a default on the Secrets / Environment page"]
    ] as const) {
      await answer(el, { errors: [], notes: [], credentials: status({ keys: [{ key: "OPENAI_API_KEY", source }] }) });
      expect(creds(el)).toBe(`Uses OPENAI_API_KEY ${words}`);
    }
  });

  it("no_key_with_sign_in_says_you_sign_in_inside_the_terminal", async () => {
    check = { errors: [], notes: [], credentials: status({ keys: [{ key: "ANTHROPIC_API_KEY", source: null }], sign_in: true }) };
    const el = await mount(defaults());
    await vi.waitFor(() => expect(creds(el)).toBe("No key set. You sign in, or set a key, inside the terminal."));
    expect(q(el, ".creds.missing")).toBeNull();
  });

  it("the_refusal_wins_lists_the_models_keys_opens_provider_keys_and_blocks_create", async () => {
    const el = await mount(defaults());
    // A key is found for the agent, but not the one this model needs: the refusal wins.
    await answer(el, { errors: [{ field: "credentials", message: MISSING }], notes: [], credentials: status({ keys: [{ key: "OPENAI_API_KEY", source: null }], missing: MISSING }) });
    expect(creds(el)).toContain("Needs one of: OPENAI_API_KEY");
    expect(alerts(el)).toContain(MISSING);
    expect(q<HTMLButtonElement>(el, "footer .btn.primary")?.disabled).toBe(true);
    const seen: unknown[] = [];
    const kept: unknown[] = [];
    const on = (e: Event) => seen.push((e as CustomEvent).detail);
    window.addEventListener("nsb-open-settings", on);
    el.addEventListener("nsb-keep-sheet", (e) => kept.push((e as CustomEvent).detail));
    try {
      [...(el.shadowRoot?.querySelectorAll<HTMLElement>(".creds nsb-button") ?? [])].find((b) => b.textContent?.includes("Open Provider keys"))?.click();
      expect(seen).toEqual(["keys"]);
      // The form is kept for the next New sandbox in this session.
      expect(kept).toEqual([el.req]);
    } finally {
      window.removeEventListener("nsb-open-settings", on);
    }
  });

  it("an_oauth_only_model_needs_no_key_and_an_unreadable_store_says_so", async () => {
    const el = await mount(defaults());
    await answer(el, { errors: [], notes: [], credentials: status() });
    expect(creds(el)).toBe("This agent needs no provider key with this model.");
    await answer(el, { errors: [{ field: "credentials", message: MISSING }], notes: [], credentials: status({ keys: [{ key: "ANTHROPIC_API_KEY", source: null }], missing: MISSING, store_problem: "the key file is missing" }) });
    // The refusal wins and names the store problem too.
    expect(creds(el)).toContain("Needs one of: ANTHROPIC_API_KEY");
    expect(creds(el)).toContain("The secret store can't be read: the key file is missing.");
    // No key found and none refused: the store problem is the reason.
    await answer(el, { errors: [], notes: [], credentials: status({ keys: [{ key: "ANTHROPIC_API_KEY", source: null }], sign_in: true, store_problem: "the key file is missing" }) });
    expect(creds(el)).toContain("The secret store can't be read: the key file is missing.");
  });

  it("an_agent_or_mode_switch_shows_checking_and_create_waits_no_stale_answer", async () => {
    check = { errors: [], notes: [], credentials: status({ keys: [{ key: "ANTHROPIC_API_KEY", source: "stored" }] }) };
    const el = await mount(defaults());
    // On first mount: Checking…, never a guess.
    expect(creds(el)).toBe("Checking…");
    expect(q<HTMLButtonElement>(el, "footer .btn.primary")?.disabled).toBe(true);
    await vi.waitFor(() => expect(creds(el)).toContain("Uses ANTHROPIC_API_KEY"));
    expect(q<HTMLButtonElement>(el, "footer .btn.primary")?.disabled).toBe(false);
    [...(el.shadowRoot?.querySelectorAll<HTMLButtonElement>('[role="radio"]') ?? [])].find((b) => b.textContent?.includes("codex"))?.click();
    await el.updateComplete;
    expect(creds(el)).toBe("Checking…");
    expect(q<HTMLButtonElement>(el, "footer .btn.primary")?.disabled).toBe(true);
    await vi.waitFor(() => expect(el.checking).toBe(false));
  });

  // The sheet has no field for --use-env names (removed: the picker covers
  // variables); a request prefilled with them (the palette's /add --use-env,
  // Retry) still sends them, and a name the app can't find still blocks
  // Create with a plain line above the buttons.
  it("no_environment_group_but_prefilled_use_env_keys_are_sent_and_checked", async () => {
    foundKeys = ["GITHUB_TOKEN"];
    const el = await mount(defaults(), { use_env: ["GITHUB_TOKEN", "NOPE_KEY"] });
    await el.updateComplete;
    const root = el.shadowRoot;
    expect(root?.querySelector(".group.use-env")).toBeNull();
    expect(root?.querySelector("#use-env")).toBeNull();
    expect(root?.textContent).not.toContain("From this computer's environment");
    expect(root?.querySelector("nsb-entry-picker")?.querySelector("*")).toBeNull();
    await vi.waitFor(() => expect(alerts(el)).toContain("environment key(s) not found in the app's environment, login shell or secret store: NOPE_KEY"));
    expect(q<HTMLButtonElement>(el, "footer .btn.primary")?.disabled).toBe(true);
    // Only found names: Create sends them.
    foundKeys = ["GITHUB_TOKEN"];
    const ok = await mount(defaults(), { use_env: ["GITHUB_TOKEN"] });
    await vi.waitFor(() => expect(ok.checking).toBe(false));
    await vi.waitFor(() => expect(ok.envStatus).toEqual({ GITHUB_TOKEN: true }));
    expect(alerts(ok)).toEqual([]);
    Object.assign(created, { req: null });
    await ok.submit();
    expect(created.req?.use_env).toEqual(["GITHUB_TOKEN"]);
  });
});

describe("layout in titled groups (phase 3)", () => {
  const q = <T extends Element>(el: El, sel: string) => el.shadowRoot?.querySelector<T>(sel) ?? null;
  const summary = (el: El) => (q(el, ".rsum span")?.textContent ?? "").trim();
  const fields = (el: El) => q<HTMLElement>(el, ".res-fields");

  it("groups_come_in_order_with_their_fields", async () => {
    const el = await mount(defaults(), { project: "/code/app" });
    const titles = [...(el.shadowRoot?.querySelectorAll(".body > section.grp > h4") ?? [])].map((h) => h.textContent?.trim());
    expect(titles).toEqual(["Agent", "Project", "Run", "Resources", "Credentials", "Secrets & variables"]);
    // Skills and MCP servers have one title each: their picker's, on the Add button's line.
    for (const [sec, tag, title, add] of [["skills", "nsb-skill-picker", "Skills", "Add skills"], ["mcp", "nsb-mcp-picker", "MCP servers", "Add servers"]] as const) {
      expect(q(el, `section.grp.${sec} > h4`)).toBeNull();
      const head = q(el, `section.grp.${sec} ${tag}`)?.shadowRoot?.querySelector(".gh");
      expect(head?.querySelector("h4")?.firstChild?.textContent?.trim()).toBe(title);
      expect(head?.querySelector("nsb-button")?.textContent?.trim()).toBe(add);
    }
    const ids = (sec: string) => [...(el.shadowRoot?.querySelectorAll(`section.grp.${sec} [id]`) ?? [])].map((e) => e.id).filter((id) => !id.startsWith("sec-"));
    expect(ids("agent")).toEqual(["model"]);
    expect(ids("project")).toEqual(["start", "project", "project-mode", "branch"]);
    expect(ids("run")).toEqual(["mode", "name", "permissions"]);
    expect(q(el, "section.grp.agent .agents")).not.toBeNull();
    expect(q(el, "section.grp.credentials .creds")).not.toBeNull();
    expect(q(el, "section.grp.env nsb-entry-picker")).not.toBeNull();
    expect(q(el, "section.grp.skills nsb-skill-picker")).not.toBeNull();
    // Each group is named by its title.
    expect(q(el, "section.grp.run")?.getAttribute("aria-labelledby")).toBe("sec-run");
  });

  it("resources_are_a_summary_with_edit_until_opened", async () => {
    const el = await mount(defaults());
    expect(summary(el)).toBe("2 vCPU · 2 GB · no timeout");
    expect(fields(el)?.hidden).toBe(true);
    const edit = [...(el.shadowRoot?.querySelectorAll<HTMLElement>(".rsum nsb-button") ?? [])].find((b) => b.textContent?.trim() === "Edit");
    edit?.click();
    await el.updateComplete;
    expect(fields(el)?.hidden).toBe(false);
    expect(q(el, ".rsum")).toBeNull();
    // Each field has its own visible label.
    expect([...(el.shadowRoot?.querySelectorAll(".res-fields > label") ?? [])].map((l) => l.textContent?.trim())).toEqual(["vCPUs", "Memory", "Timeout"]);
  });

  it("a_size_fills_in_both_numbers", async () => {
    setHostLimits({ cpu_count: 10, memory_total_bytes: 6 * 2 ** 30, memory_available_bytes: null, disk_free_bytes: null });
    try {
      const el = await mount(defaults());
      const size = q<NsbSegmented>(el, "#size")!;
      const choose = async (value: string) => {
        size.dispatchEvent(new CustomEvent("change", { detail: { value } }));
        await el.updateComplete;
      };
      // The agent's own 2 vCPU and 2 GB have no name; Large needs more memory than there is.
      expect(size.value).toBe("Custom");
      expect(size.options.map((o) => [o.label, o.disabled ?? false])).toEqual([["Small", false], ["Standard", false], ["Large", true], ["Extra large", true], ["2X large", true], ["Custom", false]]);
      await choose("Small");
      expect([el.req.cpus, el.req.memory_mb, size.value, summary(el)]).toEqual([1, 2048, "Small", "1 vCPU · 2 GB · no timeout"]);
      expect(fields(el)?.hidden).toBe(true);
      // Custom starts from the numbers that are there, and stays chosen.
      await choose("Custom");
      expect([el.req.cpus, el.req.memory_mb, size.value, fields(el)?.hidden]).toEqual([1, 2048, "Custom", false]);
      await choose("Standard");
      expect([el.cpusText, el.memoryGb, size.value]).toEqual(["2", "4", "Standard"]);
      const type = async (id: string, value: string) => {
        q(el, id)!.dispatchEvent(new CustomEvent("input", { detail: { value } }));
        await el.updateComplete;
        return size.value;
      };
      expect(await type("#cpus", "99")).toBe("Custom");
      expect(await type("#cpus", "3")).toBe("Custom");
      expect(await type("#cpus", "2")).toBe("Standard");
    } finally {
      setHostLimits(null);
    }
  });

  it("resources_open_by_themselves_when_changed_from_the_defaults_or_invalid", async () => {
    const saved = await mount(defaults({ cpus: 4, timeout_secs: 3600 }));
    // The saved defaults are the defaults: still one line.
    expect(summary(saved)).toBe("4 vCPU · 2 GB · 1 hour");
    expect(fields(saved)?.hidden).toBe(true);
    const changed = await mount(defaults(), { cpus: 6 });
    expect(fields(changed)?.hidden).toBe(false);
    setHostLimits({ cpu_count: 4, memory_total_bytes: 16 * 2 ** 30, memory_available_bytes: null, disk_free_bytes: null });
    try {
      const invalid = await mount(defaults({ cpus: 8 }));
      expect(invalid.fieldErrors().some((e) => e.startsWith("vCPUs: "))).toBe(true);
      expect(fields(invalid)?.hidden).toBe(false);
    } finally {
      setHostLimits(null);
    }
  });
});

describe("review fixes", () => {
  const q = <T extends Element>(el: El, sel: string) => el.shadowRoot?.querySelector<T>(sel) ?? null;

  it("resources_that_opened_by_themselves_stay_open_while_typing", async () => {
    setHostLimits({ cpu_count: 10, memory_total_bytes: 16 * 2 ** 30, memory_available_bytes: null, disk_free_bytes: null });
    try {
      // 64 GB saved on a 16 GB computer: adjusted with a note, so Resources open.
      const el = await mount(defaults({ memory_mb: 64 * 1024 }));
      expect(q<HTMLElement>(el, ".res-fields")?.hidden).toBe(false);
      const mem = q<NsbTextField>(el, "nsb-text-field#memory");
      mem?.dispatchEvent(new CustomEvent("input", { detail: { value: "16" } }));
      await el.updateComplete;
      // The note is gone and the value is the default again: still open.
      expect(el.memoryNote).toBe("");
      expect(q<HTMLElement>(el, ".res-fields")?.hidden).toBe(false);
    } finally {
      setHostLimits(null);
    }
  });

  it("only_the_pickers_own_change_sets_picks", async () => {
    const el = await mount(defaults());
    const picker = q<NsbEntryPicker>(el, "nsb-entry-picker");
    picker?.dispatchEvent(new CustomEvent("change", { detail: { value: "GITHUB_TOKEN" } }));
    await el.updateComplete;
    expect(el.req.picks).toEqual({ picked: [], excluded: [] });
  });
});

describe("review fixes, round 2", () => {
  const q = <T extends Element>(el: El, sel: string) => el.shadowRoot?.querySelector<T>(sel) ?? null;
  const creds = (el: El) => (q(el, ".creds")?.textContent ?? "").replace(/\s+/g, " ").trim();

  it("cmd_enter_waits_while_checking", async () => {
    Object.assign(created, { req: null });
    const el = await mount(defaults());
    expect(el.checking).toBe(true);
    await el.submit();
    expect(created.req).toBeNull();
    await vi.waitFor(() => expect(el.checking).toBe(false));
    await el.submit();
    expect(created.req).not.toBeNull();
  });

  it("a_hung_check_gives_up_and_lets_create_through", async () => {
    const before = NsbNewAgentClass.checkTimeoutMs;
    NsbNewAgentClass.checkTimeoutMs = 60;
    try {
      const el = await mount(defaults());
      hang = true;
      q<NsbSegmented>(el, "nsb-segmented#mode")?.dispatchEvent(new CustomEvent("change", { detail: { value: "headless" } }));
      expect(el.checking).toBe(true);
      await vi.waitFor(() => expect(el.checking).toBe(false), { timeout: 2000 });
      await el.updateComplete;
      expect(creds(el)).toBe("Checked again when you create the sandbox.");
    } finally {
      hang = false;
      NsbNewAgentClass.checkTimeoutMs = before;
    }
  });

  it("a_headless_form_keeps_and_restores_the_interactive_permissions", async () => {
    const el = await mount(defaults({ permissions: "accept-edits" }));
    q<NsbSegmented>(el, "nsb-segmented#mode")?.dispatchEvent(new CustomEvent("change", { detail: { value: "headless" } }));
    await el.updateComplete;
    const kept: Partial<NewAgentReq>[] = [];
    el.addEventListener("nsb-keep-sheet", (e) => kept.push((e as CustomEvent<Partial<NewAgentReq>>).detail));
    el.keepForSettings();
    expect(kept[0]).toMatchObject({ headless_prompt: "", permissions: "accept-edits" });
    // Reopened from it: headless sends no level, Interactive gets it back.
    const again = await mount(defaults(), kept[0]);
    expect(again.req.permissions).toBeNull();
    q<NsbSegmented>(again, "nsb-segmented#mode")?.dispatchEvent(new CustomEvent("change", { detail: { value: "interactive" } }));
    await again.updateComplete;
    expect(again.req.permissions).toBe("accept-edits");
  });

  it("a_model_the_catalog_changes_asks_again", async () => {
    const el = await mount(defaults());
    await vi.waitFor(() => expect(el.checking).toBe(false));
    el.catalog = CATALOG.map((a) => (a.name === "claude" ? { ...a, models: ["claude-next"], default_model: "claude-next" } : a));
    await el.updateComplete;
    expect(el.req.model).toBe("claude-next");
    expect(el.checking).toBe(true);
  });
});

describe("agent_check timing", () => {
  it("typing_vcpus_asks_the_core_once_after_a_pause", async () => {
    const el = await mount(defaults());
    await new Promise((r) => setTimeout(r, 350));
    const before = ipcCalls.filter((c) => c === "agent_check").length;
    const cpus = el.shadowRoot?.querySelector<NsbTextField>("nsb-text-field#cpus");
    for (const v of ["1", "2", "3", "4"]) cpus?.dispatchEvent(new CustomEvent("input", { detail: { value: v } }));
    expect(ipcCalls.filter((c) => c === "agent_check").length).toBe(before);
    await new Promise((r) => setTimeout(r, 350));
    expect(ipcCalls.filter((c) => c === "agent_check").length).toBe(before + 1);
    expect(el.req.cpus).toBe(4);
  });
});

describe("the project's home", () => {
  const used = { volume: "shop", in_use: true, by: "web", has_pane: true };
  const home = (el: El) => el.shadowRoot?.querySelector<NsbSegmented>("nsb-segmented#home") ?? null;
  const open = async (h: CreateCheck["home"]) => {
    check = { errors: [], notes: [], home: h };
    const el = await mount(defaults(), { project: "/code/shop" });
    await vi.waitFor(() => expect(el.checking).toBe(false));
    await el.updateComplete;
    return el;
  };

  afterEach(() => {
    check = { errors: [], notes: [] };
  });

  it("asks_when_another_sandbox_uses_it_with_the_copy_chosen", async () => {
    const el = await open(used);
    expect(el.shadowRoot?.querySelector(".home-used")?.textContent).toContain("web is using the home of shop. Only one sandbox can use it at a time.");
    expect(home(el)?.value).toBe("copy");
    expect(home(el)?.options.map((o) => o.label)).toEqual(["Use a copy", "Start empty"]);
    await el.submit();
    expect(created.req).toMatchObject({ home_volume: "copy" });
    home(el)?.dispatchEvent(new CustomEvent("change", { detail: { value: "off" } }));
    await el.updateComplete;
    await el.submit();
    expect(created.req).toMatchObject({ home_volume: "off" });
  });

  it("another_project_is_asked_about_again", async () => {
    const el = await open(used);
    home(el)?.dispatchEvent(new CustomEvent("change", { detail: { value: "off" } }));
    check = { errors: [], notes: [] };
    const project = el.shadowRoot?.querySelector<NsbCombobox>("#project");
    project?.dispatchEvent(new CustomEvent("change", { detail: { value: "/code/other" } }));
    expect(el.checking, "Create waits for the new project's answer").toBe(true);
    await vi.waitFor(() => expect(el.checking).toBe(false));
    expect([el.req.home_volume, el.homeAnswer]).toEqual(["auto", "copy"]);
    await el.updateComplete;
    expect(home(el)).toBeNull();
  });

  it("opens_the_sandbox_that_uses_it_instead", async () => {
    const el = await open(used);
    const asked: string[] = [];
    el.addEventListener("nsb-open-pane", (e) => asked.push((e as CustomEvent<string>).detail));
    el.shadowRoot?.querySelector<HTMLElement>(".home-used nsb-button")?.click();
    expect(asked).toEqual(["web"]);
    const none = await open({ ...used, has_pane: false });
    expect(none.shadowRoot?.querySelector(".home-used nsb-button")).toBeNull();
  });

  it("asks_nothing_when_it_is_free", async () => {
    const el = await open({ volume: "shop", in_use: false, by: null, has_pane: false });
    expect(home(el)).toBeNull();
    expect(el.shadowRoot?.querySelector(".help.home")?.textContent).toBe("Its home still has the files and tools of your last sandbox there.");
    expect(el.req.home_volume).toBe("auto");
    const first = await open(undefined);
    expect(first.shadowRoot?.querySelector(".help.home")).toBeNull();
  });
});
