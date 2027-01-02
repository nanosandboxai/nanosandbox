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
import type { NsbSourceList } from "../src/components/nsb-source-list";
import type { ProjectEntry } from "../src/ipc/bindings/ProjectEntry";
import { defaultSettings } from "../src/settings";
import type { NsbTextField } from "@nanosandbox/ui/text-field";
import type { NsbSegmented } from "@nanosandbox/ui/segmented";
import type { NsbSelect } from "@nanosandbox/ui/select";
import { setHostLimits } from "../src/validation";
import type { StoreEntry } from "../src/ipc/bindings/StoreEntry";
import type { NsbGets } from "../src/components/nsb-gets";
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
/** The options the folder picker was opened with. */

/** What `store_list` answers per store (none by default), and the last `agent_create` request. */
let stores: Record<string, StoreEntry[]> = { secret: [], env: [] };
const created: { req: Record<string, unknown> | null; own?: unknown } = { req: null };

/** What `agent_check` answers (nothing to say by default), and which keys `env_keys` finds. */
let check: CreateCheck = { errors: [], notes: [] };
let foundKeys: string[] = [];
/** `agent_check` never answers. */
let hang = false;

/** What `runtime_files` answers (no problem by default). */
let files: RuntimeFiles = { problems: [], fix: "", can_repair: false };

async function mount(d: SandboxDefaults | null, initial = {}, status: (project: string) => string = () => "git, clean", projects: ProjectEntry[] = []): Promise<El> {
  stubIpc({
    runtime_files: () => files,
    agents_catalog: () => CATALOG,
    project_status: (args) => status(String(args.project)),
    env_keys: (args) => (args.keys as string[]).map((key) => ({ key, configured: foundKeys.includes(key) })),
    agent_check: () => (hang ? new Promise(() => {}) : check),
    project_repository_look: () => ({ access: "public", branches: ["main"], base: "main", problem: null }),
    store_list: (args) => ({ entries: stores[String(args.kind)] ?? [], store: "encrypted secret store" }),
    skills_list: () => [],
    mcp_list: () => [],
    artifacts_list: () => [],
    agent_create: (args) => {
      created.req = args.req as Record<string, unknown>;
      created.own = args.own;
      return 7;
    }
  });
  const el = document.createElement("nsb-new-agent") as El;
  el.defaults = d;
  el.initial = initial;
  el.projects = projects;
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
    // Another agent takes its own default model; the global resources stay.
    el.shadowRoot?.querySelector<HTMLButtonElement>('[role="radio"][aria-checked="false"]')?.click();
    await el.updateComplete;
    expect(el.req).toMatchObject({ agent: "claude", model: "claude-sonnet-4-5", cpus: 6, memory_mb: 8192 });
  });

  it("built_in_values_without_defaults", async () => {
    const el = await mount(defaults());
    expect(el.req).toMatchObject({ agent: "claude", model: null, cpus: 1, memory_mb: 2048, timeout_secs: null, permissions: null });
    const none = await mount(null);
    expect(none.req).toMatchObject({ agent: "claude", model: null, cpus: 1, memory_mb: 2048 });
  });

  it("a_saved_memory_off_the_step_is_adjusted_visibly", async () => {
    setHostLimits({ cpu_count: 10, memory_total_bytes: 16 * 2 ** 30, memory_available_bytes: null, disk_free_bytes: null });
    try {
      const el = await mount(defaults({ memory_mb: 3000 }));
      expect(el.req.memory_mb).toBe(3072);
      expect(el.memoryNote).toBe("The saved memory was adjusted to what this computer can give.");
      expect(el.shadowRoot?.querySelector(".grp.resources .help.note")?.textContent).toBe(el.memoryNote);
      expect(el.fieldErrors()).toEqual([]);
      // Above this computer's RAM: down to it, said so.
      const big = await mount(defaults({ memory_mb: 64 * 1024 }));
      expect(big.req.memory_mb).toBe(16 * 1024);
      expect(big.memoryNote).not.toBe("");
    } finally {
      setHostLimits(null);
    }
  });

  it("an_unknown_model_is_another_one_by_its_name", async () => {
    const el = await mount(defaults({ models: { claude: "claude-next-9" } }));
    expect(el.req.model).toBe("claude-next-9");
    expect(el.fieldErrors()).toEqual([]);
    // It is no known one, so it shows as another one, by its name.
    expect(el.shadowRoot?.querySelector<NsbSelect>("nsb-select#model")?.value).toBe("own");
    expect(el.shadowRoot?.querySelector<NsbTextField>("nsb-text-field#model-name")?.value).toBe("claude-next-9");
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
    el.shadowRoot?.querySelector("#size")?.dispatchEvent(new CustomEvent("change", { detail: { value: "Large" } }));
    el.shadowRoot?.querySelector("#model")?.dispatchEvent(new CustomEvent("change", { detail: { value: "gpt-5.4-mini" } }));
    await el.updateComplete;
    expect(el.req).toMatchObject({ cpus: 4, memory_mb: 8192, model: "gpt-5.4-mini" });
    expect(JSON.stringify(d)).toBe(snapshot);
    expect(ipcCalls).not.toContain("settings_set");
  });

  // Every control is the kit's (Task 34): Mode is a segmented control, the
  // prompt a multiline field.
  it("kit_controls_drive_mode_and_prompt", async () => {
    const el = await mount(defaults());
    const root = el.shadowRoot;
    const mode = root?.querySelector<NsbSegmented>("nsb-segmented#mode");
    expect(mode?.options.map((o) => o.label)).toEqual(["Interactive", "Non-interactive"]);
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

describe("what the sandbox works with", () => {
  const q = <T extends Element>(el: El, sel: string) => el.shadowRoot?.querySelector<T>(sel) ?? null;
  const seg = (el: El) => q<NsbSegmented>(el, "nsb-segmented#works-with");
  const branch = (el: El) => q(el, "#branch");
  const list = (el: El) => q<NsbSourceList>(el, "nsb-source-list")!;
  const folder = (path: string) => ({ path, exists: true, git: false, address: null, branch: null });
  const app = { id: "/code/app", name: "app", folders: [folder("/code/app")], repositories: [], last_used_ms: 0 };
  const shop = { id: "shop", name: "Web shop", folders: [folder("/a/web"), folder("/a/api")], repositories: [{ address: "https://h.io/a/one.git", name: "a/one", copy: "/n/projects/one" }], last_used_ms: 0 };
  const pick = async (el: El, id: string) => {
    q(el, "#project")?.dispatchEvent(new CustomEvent("change", { detail: { value: id } }));
    await el.updateComplete;
  };

  it("a_project_starts_with_its_one_folder_and_repositories_are_switched_to", async () => {
    const el = await mount(defaults(), { project: "/code/app" }, () => "git, clean", [app, shop]);
    expect(seg(el)?.options.map((o) => o.label)).toEqual(["Folders", "Git repositories"]);
    expect([seg(el)?.value, el.req.project, el.req.project_mode]).toEqual(["folders", "/code/app", "folder"]);
    expect(branch(el)).toBeNull();
    expect(q(el, ".help.sources")?.textContent).toBe("The agent changes these files directly. Choose one or more, or none to start empty.");
    await pick(el, "shop");
    seg(el)?.dispatchEvent(new CustomEvent("change", { detail: { value: "repositories" } }));
    await el.updateComplete;
    expect(el.req).toMatchObject({ project_mode: "git", sources: { project: "shop", folders: [], repositories: [{ address: "https://h.io/a/one.git", branch: null }] } });
    expect(branch(el)).not.toBeNull();
    // Another project starts with its own again.
    await pick(el, "/code/app");
    expect(el.req).toMatchObject({ project: "/code/app", project_mode: "folder", branch: null });
  });

  it("several_folders_and_one_only_for_this_sandbox", async () => {
    const el = await mount(defaults(), { project: "shop" }, () => "git, clean", [app, shop]);
    expect(el.req.sources).toEqual({ project: "shop", folders: [], repositories: [] });
    for (const value of ["/a/web", "/a/api"]) list(el).dispatchEvent(new CustomEvent("nsb-source-tick", { detail: { value, on: true } }));
    list(el).dispatchEvent(new CustomEvent("nsb-source-add", { detail: { value: "/me/notes", name: "notes", ticked: true, own: true, off: null, copy: null } }));
    await el.updateComplete;
    expect(el.req).toMatchObject({ project: null, project_mode: "folder", sources: { project: "shop", folders: ["/a/web", "/a/api", "/me/notes"], repositories: [] } });
    list(el).dispatchEvent(new CustomEvent("nsb-source-drop", { detail: "/me/notes" }));
    expect(el.req.sources?.folders).toEqual(["/a/web", "/a/api"]);
  });

  it("no_project_is_always_a_choice", async () => {
    const el = await mount(defaults(), { project: "/code/app", branch: "fix" }, () => "git, clean", [app]);
    // A branch means a clone.
    expect(el.req.project_mode).toBe("git");
    await pick(el, "");
    for (const s of list(el).items) list(el).dispatchEvent(new CustomEvent("nsb-source-drop", { detail: s.value }));
    await el.updateComplete;
    expect(el.req).toMatchObject({ project: null, branch: null, sources: { project: null, folders: [], repositories: [] } });
    expect(branch(el)).toBeNull();
    expect(el.fieldErrors()).toEqual([]);
    const again = await mount(defaults(), { project: null });
    expect(q<NsbSelect>(again, "#project")?.value).toBe("");
  });
});

describe("what it gets", () => {
  const entry = (id: string, name: string, variable: string, value: string | null, def: boolean): StoreEntry => ({ id, name, variable, value, default: def, changed_ms: 0, missing: false, used_by: [] });

  it("the_sheet_picks_store_entries_and_create_sends_picks_and_no_values", async () => {
    stores = {
      secret: [entry("s1", "GITHUB_TOKEN", "GITHUB_TOKEN", null, true), entry("s2", "work-openai", "OPENAI_API_KEY", null, false)],
      env: [entry("e1", "NODE_ENV", "NODE_ENV", "development", true), entry("e2", "staging-api", "API_URL", "https://staging.internal", false)]
    };
    Object.assign(created, { req: null });
    try {
      const el = await mount(defaults());
      const gets = () => el.shadowRoot?.querySelector("nsb-launch-library")?.shadowRoot?.querySelector<NsbGets>("nsb-gets");
      const group = () => gets()?.groups.find((g) => g.kind === "variables");
      await vi.waitFor(() => expect(group()?.entries.length).toBe(4));
      // Nothing is chosen yet, and the defaults stand first.
      expect(group()?.entries.map((e) => [e.id, e.on])).toEqual([["s1", false], ["e1", false], ["s2", false], ["e2", false]]);
      gets()?.dispatchEvent(new CustomEvent("nsb-gets", { detail: { do: "use", kind: "variables", ids: ["s1", "s2"] } }));
      await vi.waitFor(() => expect(group()?.entries.filter((e) => e.on).map((e) => e.id)).toEqual(["s1", "s2"]));
      await vi.waitFor(() => expect(el.checking).toBe(false));
      // A new default that the form didn't show doesn't go along unseen.
      stores.env.push(entry("e3", "LATE", "LATE", "1", true));
      await el.submit();
      expect(created.req).toBeNull();
      expect(el.error).toContain("something new for this launch: LATE");
      await vi.waitFor(() => expect(group()?.entries.length).toBe(5));
      await vi.waitFor(() => expect(el.checking).toBe(false));
      await el.submit();
      // What isn't ticked is left out, also where sandboxes get it by default.
      expect(created.req?.picks).toEqual({ picked: ["s1", "s2"], excluded: ["e1", "e3"] });
      // Ids only: no `env` list and no value crosses to Rust.
      expect(created.req).not.toHaveProperty("env");
      expect(JSON.stringify(created.req)).not.toContain("development");
    } finally {
      stores = { secret: [], env: [] };
    }
  });
});

describe("only for this sandbox", () => {
  it("sends_the_names_in_the_request_and_the_values_beside_it", async () => {
    const el = await mount(defaults());
    const root = () => el.shadowRoot!;
    const text = async (i: number, part: "name" | "value", value: string) => {
      root().querySelectorAll(`.ev-${part}`)[i].dispatchEvent(new CustomEvent("input", { detail: { value } }));
      await el.updateComplete;
    };
    // A row that isn't touched is none.
    expect(el.fieldErrors()).toEqual([]);
    await text(0, "name", "DB_PASS");
    expect(el.fieldErrors()).toEqual(["Only for this sandbox: Type a value"]);
    await text(0, "value", "s3cret");
    root().querySelector<HTMLElement>(".another")?.click();
    await el.updateComplete;
    await text(1, "name", "DB_PASS");
    await text(1, "value", "x");
    expect(el.fieldErrors()).toEqual(["Only for this sandbox: It is there twice"]);
    await text(1, "name", "LEVEL");
    await vi.waitFor(() => expect(el.checking).toBe(false));
    await el.submit();
    expect(created.req?.own_env).toEqual(["DB_PASS", "LEVEL"]);
    expect(JSON.stringify(created.req)).not.toContain("s3cret");
    expect(created.own).toEqual([
      { name: "DB_PASS", value: "s3cret" },
      { name: "LEVEL", value: "x" }
    ]);
  });

  it("lines_of_an_env_file_become_rows", async () => {
    const el = await mount(defaults());
    const paste = new Event("paste", { cancelable: true });
    Object.assign(paste, { clipboardData: { getData: () => 'export A=1\n# note\nB="two words" \n' } });
    el.shadowRoot?.querySelector(".ev-name")?.dispatchEvent(paste);
    expect(paste.defaultPrevented).toBe(true);
    expect(el.own).toEqual([
      { name: "A", value: "1" },
      { name: "B", value: "two words" }
    ]);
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

  it("a_folder_that_cant_be_used_blocks_create", async () => {
    check = { errors: [{ field: "sources", message: "No folder at /code/gone" }], notes: [] };
    const el = await mount(defaults(), { project: "/code/gone" });
    await vi.waitFor(() => expect(el.blockers()).toEqual(["No folder at /code/gone"]));
    await el.updateComplete;
    expect(create(el)?.disabled).toBe(true);
    expect(create(el)?.title).toBe("No folder at /code/gone");
  });

  it("a_branch_in_use_blocks_create_and_an_existing_branch_gets_a_note", async () => {
    check = { errors: [{ field: "branch", message: "Branch feat/y is used by sandbox claude-1" }], notes: [] };
    const el = await mount(defaults(), { project: "/code/app", branch: "feat/y" });
    await vi.waitFor(() => expect(el.fieldErrors()).toContain("Branch: Branch feat/y is used by sandbox claude-1"));
    await el.updateComplete;
    expect(field<NsbTextField>(el, "nsb-text-field#branch")?.error).toBe("Branch feat/y is used by sandbox claude-1");
    // Launch says it, and launches nothing.
    expect(el.shadowRoot?.querySelector("footer small.err")).toBeNull();
    create(el)?.click();
    await vi.waitFor(() => expect(el.shadowRoot?.querySelector("footer small.err")?.textContent).toBe("Branch: Branch feat/y is used by sandbox claude-1"));
    expect(el.busy).toBe(false);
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
    const shown = () => [...(el.shadowRoot?.querySelectorAll(".grp.resources .help.note") ?? [])].map((n) => n.textContent);
    await vi.waitFor(() => expect(shown()).toEqual(check.notes.map((n) => n.message)));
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

  it("a_picked_size_survives_an_agent_switch", async () => {
    const el = await mount(defaults());
    await pickAgent(el, "codex");
    // Every agent starts with the same size.
    expect(el.req).toMatchObject({ agent: "codex", cpus: 1, memory_mb: 2048 });
    await type(el, "#size", "Standard");
    await pickAgent(el, "claude");
    expect(el.req).toMatchObject({ agent: "claude", cpus: 2, memory_mb: 4096 });
  });

  it("an_optional_name_uses_the_name_rule_and_the_duplicate_check", async () => {
    const el = await mount(defaults());
    const name = q<NsbTextField>(el, "nsb-text-field#name");
    expect(name?.label).toBe("Name");
    expect(name?.placeholder).toBe("optional, like api-refactor");
    expect(el.req.name).toBeNull();
    await type(el, "nsb-text-field#name", "-bad");
    expect(el.fieldErrors()).toContain("Name: Start with a letter or digit");
    expect(el.req.name).toBe("-bad");
    check = { errors: [{ field: "name", message: "A sandbox named review already exists" }], notes: [] };
    await type(el, "nsb-text-field#name", "review");
    await vi.waitFor(() => expect(el.fieldErrors()).toContain("Name: A sandbox named review already exists"));
    await el.updateComplete;
    expect(q<NsbTextField>(el, "nsb-text-field#name")?.error).toBe("A sandbox named review already exists");
    q<HTMLButtonElement>(el, "footer .btn.primary")?.click();
    await vi.waitFor(() => expect(q(el, "footer small.err")?.textContent).toBe("Name: A sandbox named review already exists"));
    // Blank again: automatic, nothing to check.
    check = { errors: [], notes: [] };
    await type(el, "nsb-text-field#name", "");
    expect(el.req.name).toBeNull();
  });

  it("lands_after_is_a_choice_or_an_own_time", async () => {
    const el = await mount(defaults({ timeout_secs: 7200 }));
    const lands = () => q<NsbSegmented>(el, "nsb-segmented#lands");
    const pick = async (value: string) => {
      lands()?.dispatchEvent(new CustomEvent("change", { detail: { value } }));
      await el.updateComplete;
    };
    expect(lands()?.value).toBe("7200");
    expect(q(el, ".time")).toBeNull();
    // The own time starts from the one that was chosen.
    await pick("own");
    expect(el.req.timeout_secs).toBe(7200);
    await type(el, ".time .minutes", "30");
    expect(el.req.timeout_secs).toBe(9000);
    await type(el, ".time .hours", "");
    await type(el, ".time .minutes", "");
    expect(el.fieldErrors()).toContain("Ends after: Type hours, minutes, or both");
    await pick("never");
    expect([el.req.timeout_secs, el.fieldErrors()]).toEqual([null, []]);
    // A saved default that is none of the times shows as an own one.
    const odd = await mount(defaults({ timeout_secs: 5400 }));
    expect(q<NsbSegmented>(odd, "nsb-segmented#lands")?.value).toBe("own");
    expect(q<NsbTextField>(odd, ".time .minutes")?.value).toBe("30");
  });

  it("permissions_are_asked_only_with_someone_there", async () => {
    const el = await mount(defaults());
    const perm = () => q<NsbSegmented>(el, "nsb-segmented#permissions");
    const mode = async (value: string) => {
      q<NsbSegmented>(el, "nsb-segmented#mode")?.dispatchEvent(new CustomEvent("change", { detail: { value } }));
      await el.updateComplete;
    };
    expect(perm()?.options.map((o) => o.label)).toEqual(["Ask first", "Accept edits", "Allow everything"]);
    expect(q(el, ".help.permissions")?.textContent).toBe("The agent asks before it edits files or runs commands.");
    perm()?.dispatchEvent(new CustomEvent("change", { detail: { value: "accept-edits" } }));
    await el.updateComplete;
    expect(el.req.permissions).toBe("accept-edits");
    expect(q(el, ".help.permissions")?.textContent).toBe("File edits go ahead without asking; commands still ask.");
    await mode("headless");
    expect(perm()).toBeNull();
    expect(el.req.permissions).toBeNull();
    expect(q(el, ".help.mode")?.textContent).toContain("needs a provider key");
    // Back to Interactive: the choice comes back.
    await mode("interactive");
    expect([el.req.permissions, perm()?.value]).toEqual(["accept-edits", "accept-edits"]);
  });

  it("the_branch_placeholder_is_plain_words", async () => {
    const el = await mount(defaults(), { project: "/code/app", project_mode: "git" });
    expect(q<NsbTextField>(el, "nsb-text-field#branch")?.placeholder).toBe("agent/fix-login");
  });

});

describe("credentials and --use-env names (phase 2)", () => {
  const q = <T extends Element>(el: El, sel: string) => el.shadowRoot?.querySelector<T>(sel) ?? null;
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

  it("the_refusal_wins_lists_the_models_keys_opens_provider_keys_and_blocks_create", async () => {
    const el = await mount(defaults());
    // A key is found for the agent, but not the one this model needs: the refusal wins.
    await answer(el, { errors: [{ field: "credentials", message: MISSING }], notes: [], credentials: status({ keys: [{ key: "OPENAI_API_KEY", source: null }], missing: MISSING }) });
    expect(alerts(el)).toContain(MISSING);
    expect(q<HTMLButtonElement>(el, "footer .btn.primary")?.disabled).toBe(true);
    const seen: unknown[] = [];
    const kept: unknown[] = [];
    const on = (e: Event) => seen.push((e as CustomEvent).detail);
    window.addEventListener("nsb-open-settings", on);
    el.addEventListener("nsb-keep-sheet", (e) => kept.push((e as CustomEvent).detail));
    try {
      [...(el.shadowRoot?.querySelectorAll<HTMLElement>("footer nsb-button") ?? [])].find((b) => b.textContent?.includes("Open Provider keys"))?.click();
      expect(seen).toEqual(["keys"]);
      // The form is kept for the next New sandbox in this session.
      expect(kept).toEqual([{ ...el.req, own: [] }]);
    } finally {
      window.removeEventListener("nsb-open-settings", on);
    }
  });

  it("create_waits_for_the_answer_about_another_agent", async () => {
    check = { errors: [], notes: [], credentials: status({ keys: [{ key: "ANTHROPIC_API_KEY", source: "stored" }] }) };
    const el = await mount(defaults());
    expect(q<HTMLButtonElement>(el, "footer .btn.primary")?.disabled).toBe(true);
    await vi.waitFor(() => expect(el.checking).toBe(false));
    await el.updateComplete;
    expect(q<HTMLButtonElement>(el, "footer .btn.primary")?.disabled).toBe(false);
    [...(el.shadowRoot?.querySelectorAll<HTMLButtonElement>('[role="radio"]') ?? [])].find((b) => b.textContent?.includes("codex"))?.click();
    await el.updateComplete;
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

  it("groups_come_in_order_with_their_fields", async () => {
    const el = await mount(defaults(), { project: "/code/app" });
    const titles = [...(el.shadowRoot?.querySelectorAll(".body > section.grp > h4") ?? [])].map((h) => h.textContent?.trim());
    expect(titles).toEqual(["What it gets", "Only for this sandbox"]);
    // The fields, in the web app's order.
    const labels = [...(el.shadowRoot?.querySelectorAll(".form > label") ?? [])].map((l) => l.textContent?.trim());
    expect(labels).toEqual(["Project", "Name", "Works with", "Agent", "Model", "Mode", "Permissions", "Keep the files?", "Size", "Ends after"]);
    const boxes = q(el, "nsb-launch-library")?.shadowRoot?.querySelector("nsb-gets")?.shadowRoot?.querySelectorAll("section > header b") ?? [];
    expect([...boxes].map((b) => b.textContent)).toEqual(["Skills", "MCP servers", "Secrets & variables", "Artifacts"]);
    expect(q(el, "section.grp.gets")?.getAttribute("aria-labelledby")).toBe("sec-gets");
    expect(q(el, ".creds, .cmdline, #home")).toBeNull();
  });

  it("resources_are_a_size_and_a_timeout_without_numbers", async () => {
    const el = await mount(defaults());
    const res = q(el, "section.grp.resources")!;
    expect([...res.querySelectorAll(".form > label")].map((l) => l.textContent?.trim())).toEqual(["Size", "Ends after"]);
    expect(q<NsbSegmented>(el, "#size")?.value).toBe("Small");
    expect(q(el, ".help.size")?.textContent).toBe("Quick fixes and scripts.");
    expect(res.textContent).not.toMatch(/vCPU|GB/);
  });

  it("a_size_sets_both_numbers", async () => {
    setHostLimits({ cpu_count: 10, memory_total_bytes: 6 * 2 ** 30, memory_available_bytes: null, disk_free_bytes: null });
    try {
      const el = await mount(defaults());
      const size = q<NsbSegmented>(el, "#size")!;
      // Large needs more memory than there is.
      expect(size.options.map((o) => [o.label, o.disabled ?? false])).toEqual([["Small", false], ["Standard", false], ["Large", true]]);
      size.dispatchEvent(new CustomEvent("change", { detail: { value: "Standard" } }));
      await el.updateComplete;
      expect([el.req.cpus, el.req.memory_mb, size.value, q(el, ".help.size")?.textContent]).toEqual([2, 4096, "Standard", "Most projects."]);
    } finally {
      setHostLimits(null);
    }
  });

  it("other_saved_numbers_are_kept_until_a_size_is_picked", async () => {
    const custom = await mount(defaults({ cpus: 6, memory_mb: 8192 }));
    expect(custom.req).toMatchObject({ cpus: 6, memory_mb: 8192 });
    expect(q(custom, ".help.size")?.textContent).toBe("A custom size, as it was saved. Pick a size to replace it.");
    // Only one of the two saved: the other is still the agent's own.
    const half = await mount(defaults({ cpus: 6 }));
    expect(half.req).toMatchObject({ cpus: 6, memory_mb: 2048 });
    const former = await mount(defaults({ cpus: 8, memory_mb: 16384 }));
    expect(q(former, ".help.size")?.textContent).toBe("A custom size, as it was saved. Pick a size to replace it.");
    q(former, "#size")!.dispatchEvent(new CustomEvent("change", { detail: { value: "Large" } }));
    await former.updateComplete;
    expect([former.req.cpus, former.req.memory_mb, q(former, ".help.size")?.textContent]).toEqual([4, 8192, "Big builds and test runs."]);
  });

  it("a_saved_size_this_computer_is_too_small_for_blocks_create_until_another_is_picked", async () => {
    setHostLimits({ cpu_count: 4, memory_total_bytes: 16 * 2 ** 30, memory_available_bytes: null, disk_free_bytes: null });
    try {
      const el = await mount(defaults({ cpus: 8, memory_mb: 16384 }));
      expect(el.fieldErrors()).toEqual(["Size: This computer is too small for this size. Pick a smaller one."]);
      expect(q(el, ".help.size.err")).not.toBeNull();
      q(el, "#size")!.dispatchEvent(new CustomEvent("change", { detail: { value: "Large" } }));
      await el.updateComplete;
      expect(el.fieldErrors()).toEqual([]);
    } finally {
      setHostLimits(null);
    }
  });
});

describe("review fixes, round 2", () => {
  const q = <T extends Element>(el: El, sel: string) => el.shadowRoot?.querySelector<T>(sel) ?? null;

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

  it("the_agents_default_model_stays_its_own_to_choose", async () => {
    const el = await mount(defaults());
    el.catalog = CATALOG.map((a) => (a.name === "claude" ? { ...a, models: ["claude-next"], default_model: "claude-next" } : a));
    await el.updateComplete;
    expect(el.req.model).toBeNull();
    expect(q<NsbSelect>(el, "#model")?.options.map((o) => o.label)).toEqual(["The agent's default", "Another model", "claude-next"]);
  });
});

describe("agent_check timing", () => {
  it("typing_asks_the_core_once_after_a_pause", async () => {
    const el = await mount(defaults());
    await new Promise((r) => setTimeout(r, 350));
    const before = ipcCalls.filter((c) => c === "agent_check").length;
    const name = el.shadowRoot?.querySelector<NsbTextField>("nsb-text-field#name");
    for (const v of ["s", "sh", "sho", "shop"]) name?.dispatchEvent(new CustomEvent("input", { detail: { value: v } }));
    expect(ipcCalls.filter((c) => c === "agent_check").length).toBe(before);
    await new Promise((r) => setTimeout(r, 350));
    expect(ipcCalls.filter((c) => c === "agent_check").length).toBe(before + 1);
    expect(el.req.name).toBe("shop");
  });
});

describe("keep the files", () => {
  it("is_asked_with_a_project_and_a_copy_is_used_while_they_are_in_use", async () => {
    const none = await mount(defaults(), { project: null });
    expect(none.shadowRoot?.querySelector("#keep")).toBeNull();
    check = { errors: [], notes: [], home: { volume: "shop", in_use: true, by: "web", has_pane: true } };
    const el = await mount(defaults(), { project: "/code/shop" });
    await vi.waitFor(() => expect(el.checking).toBe(false));
    await el.updateComplete;
    expect(el.shadowRoot?.querySelector(".body")?.textContent).not.toMatch(/home/i);
    await el.submit();
    expect(created.req).toMatchObject({ home_volume: "copy" });
    const clean = await mount(defaults(), { project: "/code/shop" });
    clean.shadowRoot?.querySelector("#keep")?.dispatchEvent(new CustomEvent("change", { detail: { value: "no" } }));
    await vi.waitFor(() => expect(clean.checking).toBe(false));
    await clean.submit();
    expect(created.req).toMatchObject({ home_volume: "off" });
    check = { errors: [], notes: [] };
  });
});
