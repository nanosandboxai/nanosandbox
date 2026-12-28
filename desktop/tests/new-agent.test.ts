import { describe, expect, it } from "vitest";
import type { AgentOption } from "../src/ipc/bindings/AgentOption";
import type { CredentialStatus } from "../src/ipc/bindings/CredentialStatus";
import type { Pane } from "../src/ipc/bindings/Pane";
import type { PaletteItem } from "../src/ipc/bindings/PaletteItem";
import {
  BRANCH_PLACEHOLDER,
  HEADLESS_HELP,
  addLineLeavesOut,
  addLineNote,
  agentSubtitle,
  credentialState,
  emptyRequest,
  namePlaceholder,
  permissionHelp,
  permissionOptions,
  timeoutFromSecs,
  timeoutToSecs,
  timeoutUnits,
  convertTimeout,
  visibleAgents
} from "../src/new-agent";
import { gbToMb, mbToGb } from "../src/validation";
import { appActions, paletteGroups } from "../src/palette";
import { ago } from "../src/format";

function agent(name: string, provider: string | null, configured: string[] = []): AgentOption {
  return {
    name,
    label: name,
    provider,
    providers: ["ANTHROPIC_API_KEY", "CLAUDE_CODE_OAUTH_TOKEN", "OPENAI_API_KEY"].map((key) => ({ key, configured: configured.includes(key) })),
    models: [],
    default_model: null,
    cpus: 2,
    memory_mb: 2048,
    interactive_sign_in: true
  };
}

describe("new agent sheet helpers", () => {
  it("card_subtitles_follow_the_sketch", () => {
    expect(agentSubtitle(agent("claude", "anthropic", ["CLAUDE_CODE_OAUTH_TOKEN"]))).toBe("anthropic · oauth set");
    expect(agentSubtitle(agent("codex", "openai", ["OPENAI_API_KEY"]))).toBe("openai · key set");
    expect(agentSubtitle(agent("goose", "openrouter"))).toBe("openrouter");
    expect(agentSubtitle(agent("opencode", null))).toBe("multi-provider");
  });

  it("features_four_agents_until_all_are_asked_for", () => {
    const cat = ["claude", "goose", "codex", "cursor", "opencode", "aider"].map((n) => agent(n, null));
    expect(visibleAgents(cat, false).map((a) => a.name)).toEqual(["claude", "codex", "goose", "opencode"]);
    expect(visibleAgents(cat, true)).toHaveLength(6);
  });

  it("converts_fields", () => {
    expect(mbToGb(2048)).toBe("2");
    expect(mbToGb(2560)).toBe("2.5");
    expect(gbToMb("2.5")).toBe(2560);
    expect(emptyRequest("claude")).toMatchObject({ agent: "claude", use_env: [], headless_prompt: null });
    expect(ago(0, 1)).toBeNull();
    expect(ago(1_000, 1_000 + 3 * 86_400_000)).toBe("3d ago");
    expect(ago(1_000, 1_000 + 30 * 3_600_000)).toBe("yesterday");
  });
});

describe("new sandbox sheet wording and units", () => {
  it("permissions_have_plain_labels_and_one_line_of_help", () => {
    expect(permissionOptions()).toEqual([
      { value: "default", label: "Ask first" },
      { value: "accept-edits", label: "Accept edits" },
      { value: "allow-all", label: "Allow everything" }
    ]);
    expect(permissionHelp(null, false)).toBe("The agent asks before it edits files or runs commands.");
    expect(permissionHelp("accept-edits", false)).toBe("File edits go ahead without asking; commands still ask.");
    expect(permissionHelp("allow-all", false)).toContain("without asking");
    // Headless: the runtime always allows everything (Permissions::effective).
    expect(permissionHelp("default", true)).toBe("Headless runs always allow everything: no one is there to answer.");
  });

  it("timeout_converts_between_seconds_and_the_best_unit_both_ways", () => {
    expect(timeoutFromSecs(null)).toEqual({ text: "", unit: "minutes" });
    expect(timeoutFromSecs(900)).toEqual({ text: "15", unit: "minutes" });
    expect(timeoutFromSecs(7200)).toEqual({ text: "2", unit: "hours" });
    expect(timeoutFromSecs(5400)).toEqual({ text: "90", unit: "minutes" });
    expect(timeoutFromSecs(90)).toEqual({ text: "90", unit: "seconds" });
    expect(timeoutToSecs("15", "minutes")).toBe(900);
    expect(timeoutToSecs("2", "hours")).toBe(7200);
    expect(timeoutToSecs("90", "seconds")).toBe(90);
    expect(timeoutToSecs(" ", "hours")).toBeNull();
    expect(timeoutUnits().map((u) => u.value)).toEqual(["seconds", "minutes", "hours"]);
    expect(timeoutToSecs("1.5", "hours")).toBe(5400);
    expect(convertTimeout("90", "seconds", "minutes")).toBe("1.5");
    expect(convertTimeout("7", "seconds", "hours")).toBeNull();
    expect(convertTimeout("", "seconds", "hours")).toBe("");
  });

  it("the_add_line_note_names_what_it_leaves_out", () => {
    const a = agent("claude", "anthropic");
    const req = { ...emptyRequest("claude"), cpus: 2, memory_mb: 2048 };
    expect(addLineLeavesOut(req, a)).toEqual([]);
    expect(addLineNote([])).toBe("");
    const more = { ...req, cpus: 4, memory_mb: 4096, picks: { picked: ["s1"], excluded: [] } };
    expect(addLineLeavesOut(more, a)).toEqual(["vCPUs", "memory", "secrets & variables picked here"]);
    expect(addLineNote(addLineLeavesOut(more, a))).toBe("Not in the /add line (no flag for it): vCPUs, memory, secrets & variables picked here");
    // Skills picked or left out here are not in the line either.
    expect(addLineLeavesOut({ ...req, skills: { picked: [], excluded: ["k1"] } }, a)).toEqual(["skills picked here"]);
    expect(addLineLeavesOut({ ...req, mcp: { picked: ["m1"], excluded: [] } }, a)).toEqual(["MCP servers picked here"]);
  });

  it("names_branches_and_headless_in_plain_words", () => {
    expect(BRANCH_PLACEHOLDER).toBe("new branch, named automatically");
    expect(namePlaceholder("codex")).toBe("automatic (codex-…)");
    expect(HEADLESS_HELP).toContain("needs a provider key");
    expect(HEADLESS_HELP).toContain("read-only log");
  });
});

describe("credentials row", () => {
  const st = (over: Partial<CredentialStatus> = {}): CredentialStatus => ({ keys: [], sign_in: false, missing: null, store_problem: null, ...over });
  it("renders_only_what_rust_resolved_and_the_refusal_wins", () => {
    expect(credentialState(undefined, true)).toEqual({ kind: "checking" });
    expect(credentialState(undefined, false)).toEqual({ kind: "unknown" });
    // Found for the agent, but Rust refuses for this model: the refusal wins.
    const k = (key: string, source: CredentialStatus["keys"][number]["source"]) => ({ key, source });
    expect(credentialState(st({ keys: [k("OPENAI_API_KEY", null)], missing: "no key" }), false)).toEqual({ kind: "missing", keys: ["OPENAI_API_KEY"], store: null });
    // The refusal wins over the store problem (which it then also names);
    // a found key or a model with no key is not replaced by it.
    expect(credentialState(st({ keys: [k("A", null)], missing: "no key", store_problem: "bad" }), false)).toEqual({ kind: "missing", keys: ["A"], store: "bad" });
    expect(credentialState(st({ keys: [k("A", "environment")], store_problem: "bad" }), false)).toEqual({ kind: "found", keys: [k("A", "environment")] });
    expect(credentialState(st({ store_problem: "bad" }), false)).toEqual({ kind: "none" });
    expect(credentialState(st({ keys: [k("A", null)], sign_in: true, store_problem: "bad" }), false)).toEqual({ kind: "store", problem: "bad" });
    expect(credentialState(st(), false)).toEqual({ kind: "none" });
    expect(credentialState(st({ keys: [k("A", "login_shell"), k("B", null)] }), false)).toEqual({ kind: "found", keys: [k("A", "login_shell")] });
    expect(credentialState(st({ keys: [k("A", null)], sign_in: true }), false)).toEqual({ kind: "sign-in" });
  });

});

describe("palette groups", () => {
  const pane = (id: number, agentName: string, branch: string, status: Pane["status"]): Pane => ({
    id,
    sandbox: `${agentName}-${id}`,
    agent: agentName,
    display_name: null,
    model: null,
    project: null,
    branch,
    folder: false,
    mode: "Interactive",
    status,
    startup: null,
    stopping: null,
    resumable: false
  });
  const items: PaletteItem[] = [
    { group: "Command", insert: "/kill", label: "/kill [n|name] [--keep-clone]", detail: "Kill sandbox & remove panel", command: null, pane_id: null },
    { group: "Argument", insert: "/kill claude-1", label: "claude-1", detail: "panel 0", command: "/kill", pane_id: 1 },
    { group: "Argument", insert: "/kill goose-2", label: "goose-2", detail: "panel 1", command: "/kill", pane_id: 2 }
  ];
  const panes = [pane(1, "claude", "nanosb/a3f9c1", { kind: "Connected" }), pane(2, "goose", "nanosb/c41d08", { kind: "Loading", step: "Booting microVM" })];
  const now = 1_000_000_000;
  const rows = [{ name: "claude-1", image: "claude", agent: "claude", model: null, state: "running" as const, overdue: false, saving_bytes: null, ends_with_run: null, exit_code: null, ports: [], project: null, branch: null, started_at_ms: now - 14 * 60_000, labels: {} }];

  it("groups_commands_arguments_and_go_to", () => {
    const groups = paletteGroups("/k", items, panes, rows, [{ key: "sandboxes", title: "Sandboxes", shortcut: "⌘2" }], now);
    expect(groups.map((g) => g.title)).toEqual(["Commands", "Arguments for /kill"]);
    expect(groups[0].rows[0]).toEqual({ label: "/kill [n|name] [--keep-clone]", detail: "Kill sandbox & remove panel", action: { kind: "run", line: "/kill" } });
    expect(groups[1].rows.map((r) => [r.label, r.detail])).toEqual([
      ["claude · a3f9c1", "panel 0 · running 14m"],
      ["goose · c41d08", "panel 1 · starting"]
    ]);
    const goto = paletteGroups("sand", [], panes, rows, [{ key: "sandboxes", title: "Sandboxes", shortcut: "⌘2" }], now);
    expect(goto).toEqual([{ title: "Go to", rows: [{ label: "Sandboxes", detail: "⌘2", action: { kind: "view", view: "sandboxes" } }] }]);
  });

  it("fills_commands_that_need_an_argument", () => {
    const exec: PaletteItem = { group: "Command", insert: "/exec", label: "/exec <cmd>", detail: "Run", command: null, pane_id: null };
    expect(paletteGroups("/ex", [exec], [], [], [], now)[0].rows[0].action).toEqual({ kind: "fill", line: "/exec " });
  });

  it("offers_tab_and_layout_actions", () => {
    const actions = paletteGroups("tab", [], [], [], [], now, appActions(true));
    expect(actions).toEqual([
      {
        title: "Actions",
        rows: [
          { label: "Next tab", detail: "⌘⇧]", action: { kind: "app", action: "nextTab" } },
          { label: "Previous tab", detail: "⌘⇧[", action: { kind: "app", action: "prevTab" } },
          { label: "Layout: Tabs", detail: "", action: { kind: "app", action: "layoutTabs" } }
        ]
      }
    ]);
    expect(paletteGroups("grid", [], [], [], [], now, appActions(false))[0].rows.map((r) => r.label)).toEqual(["Layout: Grid"]);
    expect(appActions(false).map((a) => a.shortcut)).toEqual(["Ctrl+Shift+N", undefined, "Ctrl+Tab", "Ctrl+Shift+Tab", undefined, undefined]);
    expect(paletteGroups("new", [], [], [], [], now, appActions(true))).toEqual([
      { title: "Actions", rows: [{ label: "New sandbox", detail: "⌘N", action: { kind: "app", action: "newSandbox" } }] }
    ]);
    // Import sandbox.yml is a palette action too (the Sandboxes page has no button).
    expect(paletteGroups("import", [], [], [], [], now, appActions(true))).toEqual([
      { title: "Actions", rows: [{ label: "Import sandbox.yml", detail: "", action: { kind: "app", action: "importSandbox" } }] }
    ]);
    // A /command query lists commands only.
    expect(paletteGroups("/t", [], [], [], [], now, appActions(true))).toEqual([]);
  });
});
